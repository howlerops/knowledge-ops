//! The people directory behind sign-in and SCIM, over the tenant registry and the graph.
//!
//! People are the graph's `Person` nodes (found by email). What an identity provider adds is
//! kept in an `internal` node per person (`ScimUser`: active, deleted, external id, and the
//! roles and teams a group granted) and per group (`ScimGroup`), readable only by the system
//! principal. A SCIM delete never removes the `Person`: what they wrote stays attributed.
//! Every call goes through the tenant's own graph, so it cannot reach another tenant.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ko_auth::{DirGroup, DirUser, Directory, DirectoryError, NewUser, UserUpdate, normalize_email};
use ko_control::SecretStore;
use ko_graph::{GraphError, ROLE_ADMIN, ROLE_MEMBER};
use ko_kernel::{
    Cause, Label, LabelSet, Node, NodeId, Person, PersonId, Record, Role, Team, TeamId, TenantId,
    TypeName,
};
use ko_kernel::{HAS_ROLE, MEMBER_OF};
use ko_store::{Ref, StoreError};
use ko_worker::{Runtime, TenantRuntime};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use uuid::Uuid;

/// The secret under which a tenant's SCIM token (its SHA-256, hex) is kept.
pub(crate) const SCIM_TOKEN: &str = "scim_token";
const SCIM_USER: &str = "ScimUser";
const SCIM_GROUP: &str = "ScimGroup";
/// Namespace for the node id of a person's `ScimUser` node.
const NAMESPACE: Uuid = Uuid::from_u128(0x6b6f_2d73_6369_6d2d_7573_6572_0000_0001);

pub(crate) struct ApiDirectory {
    runtime: Runtime,
    secrets: Arc<dyn SecretStore>,
    /// Serialises writes so two first sign-ins of one person make one person.
    write: Mutex<()>,
}

fn backend(e: impl std::fmt::Display) -> DirectoryError {
    DirectoryError::Backend(e.to_string())
}

fn is_head_moved(e: &GraphError) -> bool {
    matches!(e, GraphError::Store(StoreError::HeadMoved { .. }))
}

/// What the `ScimUser` node holds for a person.
#[derive(Debug, Clone, Default)]
struct Extra {
    active: bool,
    deleted: bool,
    external_id: Option<String>,
    scim_roles: BTreeSet<String>,
    scim_teams: BTreeSet<String>,
    /// Who added the person as a member (spec 0208), when, and the last time they signed in.
    invited_by: Option<PersonId>,
    invited_at: Option<DateTime<Utc>>,
    last_sign_in: Option<DateTime<Utc>>,
}

fn time_prop(node: &Node, key: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(node.props.get(key)?.as_str()?)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

impl Extra {
    fn fresh() -> Self {
        Self {
            active: true,
            ..Self::default()
        }
    }

    fn from_node(node: &Node) -> Self {
        let text_set = |key: &str| -> BTreeSet<String> {
            node.props
                .get(key)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        };
        Self {
            active: node
                .props
                .get("active")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            deleted: node
                .props
                .get("deleted")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            external_id: node
                .props
                .get("external_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            scim_roles: text_set("scim_roles"),
            scim_teams: text_set("scim_teams"),
            invited_by: node
                .props
                .get("invited_by")
                .and_then(|v| v.as_str()?.parse().ok()),
            invited_at: time_prop(node, "invited_at"),
            last_sign_in: time_prop(node, "last_sign_in"),
        }
    }
}

fn user_node_id(person: PersonId) -> NodeId {
    NodeId::from_uuid(Uuid::new_v5(&NAMESPACE, person.as_uuid().as_bytes()))
}

fn internal_label() -> Result<LabelSet, DirectoryError> {
    Ok(LabelSet::from_labels([
        Label::new("internal").map_err(backend)?
    ]))
}

fn extra_node(person: PersonId, e: &Extra) -> Result<Node, DirectoryError> {
    let mut props = BTreeMap::new();
    props.insert("person".to_owned(), json!(person));
    props.insert("active".to_owned(), json!(e.active));
    props.insert("deleted".to_owned(), json!(e.deleted));
    props.insert("external_id".to_owned(), json!(e.external_id));
    props.insert("scim_roles".to_owned(), json!(e.scim_roles));
    props.insert("scim_teams".to_owned(), json!(e.scim_teams));
    props.insert("invited_by".to_owned(), json!(e.invited_by));
    props.insert(
        "invited_at".to_owned(),
        json!(e.invited_at.map(|t| t.to_rfc3339())),
    );
    props.insert(
        "last_sign_in".to_owned(),
        json!(e.last_sign_in.map(|t| t.to_rfc3339())),
    );
    Ok(Node {
        id: user_node_id(person),
        ty: TypeName::new(SCIM_USER),
        props,
        labels: internal_label()?,
        scopes: BTreeSet::new(),
    })
}

fn group_node(g: &DirGroup) -> Result<Node, DirectoryError> {
    let id: Uuid = g.id.parse().map_err(backend)?;
    let mut props = BTreeMap::new();
    props.insert("display_name".to_owned(), json!(g.display_name));
    props.insert("external_id".to_owned(), json!(g.external_id));
    props.insert("members".to_owned(), json!(g.members));
    Ok(Node {
        id: NodeId::from_uuid(id),
        ty: TypeName::new(SCIM_GROUP),
        props,
        labels: internal_label()?,
        scopes: BTreeSet::new(),
    })
}

fn group_of(node: &Node) -> Option<DirGroup> {
    Some(DirGroup {
        id: node.id.as_uuid().to_string(),
        display_name: node.props.get("display_name")?.as_str()?.to_owned(),
        external_id: node
            .props
            .get("external_id")
            .and_then(Value::as_str)
            .map(str::to_owned),
        members: node
            .props
            .get("members")?
            .as_array()?
            .iter()
            .filter_map(|v| v.as_str()?.parse().ok())
            .collect(),
    })
}

/// A snapshot of everything the directory reads at one commit.
struct Snapshot {
    people: Vec<Record<Person>>,
    extras: BTreeMap<PersonId, Extra>,
}

impl Snapshot {
    fn user(&self, p: &Record<Person>) -> DirUser {
        let extra = self
            .extras
            .get(&p.value.id)
            .cloned()
            .unwrap_or_else(Extra::fresh);
        DirUser {
            id: p.value.id,
            user_name: normalize_email(p.value.email.as_deref().unwrap_or_default()),
            display_name: p.value.display_name.clone(),
            external_id: extra.external_id,
            active: extra.active && !extra.deleted,
        }
    }

    fn extra(&self, id: PersonId) -> Extra {
        self.extras.get(&id).cloned().unwrap_or_else(Extra::fresh)
    }

    fn live(&self) -> impl Iterator<Item = &Record<Person>> {
        self.people
            .iter()
            .filter(|p| p.value.email.is_some() && !self.extra(p.value.id).deleted)
    }
}

/// A member as the admin routes show them (spec 0208).
#[derive(Debug, Clone)]
pub(crate) struct Member {
    pub id: PersonId,
    pub name: String,
    pub email: String,
    pub admin: bool,
    pub active: bool,
    /// The admin role came from a SCIM group, so SCIM owns it.
    pub scim_admin: bool,
    pub last_sign_in: Option<DateTime<Utc>>,
    pub invited_by: Option<PersonId>,
    /// Added by an administrator and not signed in yet.
    pub pending: bool,
}

/// One person who holds the admin role, for the last-admin rule.
#[derive(Debug, Clone, Copy)]
pub(crate) struct AdminRow {
    pub id: PersonId,
    pub active: bool,
}

impl ApiDirectory {
    pub(crate) fn new(runtime: Runtime, secrets: Arc<dyn SecretStore>) -> Self {
        Self {
            runtime,
            secrets,
            write: Mutex::new(()),
        }
    }

    async fn rt(&self, tenant: TenantId) -> Result<TenantRuntime, DirectoryError> {
        self.runtime.tenant(tenant).await.map_err(|e| match e {
            ko_worker::RuntimeError::Control(ko_control::ControlError::NotFound) => {
                DirectoryError::NotFound
            }
            other => backend(other),
        })
    }

    async fn snapshot(&self, rt: &TenantRuntime) -> Result<Snapshot, DirectoryError> {
        let view = rt
            .graph
            .view(&rt.system_ctx(), &Ref::main())
            .await
            .map_err(backend)?;
        let people = view
            .records::<Person>()
            .await
            .map_err(backend)?
            .into_iter()
            .map(|a| a.into_inner())
            .collect();
        let mut extras = BTreeMap::new();
        for node in view
            .nodes_of_type(&TypeName::new(SCIM_USER))
            .await
            .map_err(backend)?
        {
            let node = node.into_inner();
            if let Some(person) = node
                .props
                .get("person")
                .and_then(|v| v.as_str()?.parse().ok())
            {
                extras.insert(person, Extra::from_node(&node));
            }
        }
        Ok(Snapshot { people, extras })
    }

    /// Runs `op` again if the branch head moved under it (another writer), a few times.
    async fn retry<T, F, Fut>(&self, mut op: F) -> Result<T, DirectoryError>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = Result<T, GraphError>>,
    {
        let mut last = None;
        for _ in 0..5 {
            match op().await {
                Ok(v) => return Ok(v),
                Err(e) if is_head_moved(&e) => last = Some(e),
                Err(e) => return Err(backend(e)),
            }
        }
        Err(backend(last.map(|e| e.to_string()).unwrap_or_default()))
    }

    /// The names of the roles `person` holds.
    async fn role_names(
        view: &ko_graph::View,
        person: PersonId,
    ) -> Result<BTreeSet<String>, DirectoryError> {
        Ok(view
            .out(person.into(), Some(HAS_ROLE))
            .await
            .map_err(backend)?
            .iter()
            .filter_map(|(_, n)| {
                n.props
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .collect())
    }

    /// Everyone with an email who has not been deleted, with what the admin screens show.
    pub(crate) async fn members(&self, tenant: TenantId) -> Result<Vec<Member>, DirectoryError> {
        let rt = self.rt(tenant).await?;
        let snap = self.snapshot(&rt).await?;
        let view = rt
            .graph
            .view(&rt.system_ctx(), &Ref::main())
            .await
            .map_err(backend)?;
        let mut out = Vec::new();
        for p in snap.live() {
            let id = p.value.id;
            let extra = snap.extra(id);
            let roles = Self::role_names(&view, id).await?;
            out.push(Member {
                id,
                name: p.value.display_name.clone(),
                email: normalize_email(p.value.email.as_deref().unwrap_or_default()),
                admin: roles.contains(ROLE_ADMIN),
                active: extra.active && !extra.deleted,
                scim_admin: extra.scim_roles.contains(ROLE_ADMIN),
                last_sign_in: extra.last_sign_in,
                invited_by: extra.invited_by,
                pending: extra.invited_at.is_some() && extra.last_sign_in.is_none(),
            });
        }
        out.sort_by(|a, b| a.email.cmp(&b.email));
        Ok(out)
    }

    /// Everyone who holds the admin role, email or not (a person with a token and no email can
    /// still administer), for the rule that the last admin stays.
    pub(crate) async fn admin_rows(
        &self,
        tenant: TenantId,
    ) -> Result<Vec<AdminRow>, DirectoryError> {
        let rt = self.rt(tenant).await?;
        let snap = self.snapshot(&rt).await?;
        let view = rt
            .graph
            .view(&rt.system_ctx(), &Ref::main())
            .await
            .map_err(backend)?;
        let mut out = Vec::new();
        for p in &snap.people {
            let id = p.value.id;
            let extra = snap.extra(id);
            if extra.deleted {
                continue;
            }
            if Self::role_names(&view, id).await?.contains(ROLE_ADMIN) {
                out.push(AdminRow {
                    id,
                    active: extra.active,
                });
            }
        }
        Ok(out)
    }

    /// Whether SCIM manages this workspace's people.
    pub(crate) async fn scim_managed(&self, tenant: TenantId) -> Result<bool, DirectoryError> {
        Ok(!self.auto_provision(tenant).await?)
    }

    /// The workspace that has a live person with this email, if any (any domain).
    pub(crate) async fn workspace_of(
        &self,
        email: &str,
    ) -> Result<Option<(TenantId, DirUser)>, DirectoryError> {
        let want = normalize_email(email);
        for tenant in self.runtime.registry().list().await.map_err(backend)? {
            if tenant.status != ko_control::TenantStatus::Active {
                continue;
            }
            // A workspace that cannot be read right now is skipped, never guessed at.
            let Ok(rt) = self.rt(tenant.id).await else {
                continue;
            };
            let Ok(snap) = self.snapshot(&rt).await else {
                tracing::warn!(tenant = %tenant.id, "a workspace could not be read for a member lookup");
                continue;
            };
            if let Some(p) = snap
                .live()
                .find(|p| normalize_email(p.value.email.as_deref().unwrap_or_default()) == want)
            {
                return Ok(Some((tenant.id, snap.user(p))));
            }
        }
        Ok(None)
    }

    /// Changes a person's `ScimUser` node under the write lock.
    async fn update_extra(
        &self,
        tenant: TenantId,
        person: PersonId,
        message: &str,
        change: impl FnOnce(&mut Extra),
    ) -> Result<(), DirectoryError> {
        let _guard = self.write.lock().await;
        let rt = self.rt(tenant).await?;
        let snap = self.snapshot(&rt).await?;
        snap.live()
            .find(|p| p.value.id == person)
            .ok_or(DirectoryError::NotFound)?;
        let mut extra = snap.extra(person);
        change(&mut extra);
        self.put_extra(&rt, person, &extra, message).await
    }

    /// Records who added a person and when.
    pub(crate) async fn mark_invited(
        &self,
        tenant: TenantId,
        person: PersonId,
        by: Option<PersonId>,
        now: DateTime<Utc>,
    ) -> Result<(), DirectoryError> {
        self.update_extra(tenant, person, "members: invited", |e| {
            e.invited_by = by;
            e.invited_at = Some(now);
        })
        .await
    }

    /// Records a sign-in. Best effort for the caller: a failure here never blocks a sign-in.
    pub(crate) async fn touch_sign_in(
        &self,
        tenant: TenantId,
        person: PersonId,
        now: DateTime<Utc>,
    ) -> Result<(), DirectoryError> {
        self.update_extra(tenant, person, "members: signed in", |e| {
            e.last_sign_in = Some(now);
        })
        .await
    }

    /// Gives or takes back the `admin` role. Taking it back keeps `member`. A person who is
    /// already as asked is left alone (`Ok(false)`).
    pub(crate) async fn set_admin(
        &self,
        tenant: TenantId,
        person: PersonId,
        admin: bool,
    ) -> Result<bool, DirectoryError> {
        let _guard = self.write.lock().await;
        let rt = self.rt(tenant).await?;
        let sys = rt.system_ctx();
        let me: NodeId = person.into();
        self.retry(|| async {
            let view = rt.graph.view(&sys, &Ref::main()).await?;
            let roles = view.records::<Role>().await?;
            let edges = view.out(me, Some(HAS_ROLE)).await?;
            let holds = |name: &str| {
                edges
                    .iter()
                    .any(|(_, n)| n.props.get("name").and_then(Value::as_str) == Some(name))
            };
            let named = |name: &str| roles.iter().find(|r| r.value.name == name);
            if holds(ROLE_ADMIN) == admin {
                return Ok(false);
            }
            let mut tx = rt
                .graph
                .tx_at(&sys, &ko_kernel::BranchName::main(), view.commit())
                .await?;
            if admin {
                let role = named(ROLE_ADMIN)
                    .ok_or_else(|| GraphError::UnknownRole(ROLE_ADMIN.to_owned()))?;
                tx.link(HAS_ROLE, me, role.value.id.into());
            } else {
                for (edge, node) in &edges {
                    if node.props.get("name").and_then(Value::as_str) == Some(ROLE_ADMIN) {
                        tx.unlink(edge.id);
                    }
                }
                if !holds(ROLE_MEMBER)
                    && let Some(role) = named(ROLE_MEMBER)
                {
                    tx.link(HAS_ROLE, me, role.value.id.into());
                }
            }
            tx.commit(
                Cause::System {
                    job: "members".to_owned(),
                },
                if admin {
                    "members: grant admin"
                } else {
                    "members: remove admin"
                },
                Vec::new(),
            )
            .await?;
            Ok(true)
        })
        .await
    }

    /// Gives the person another email address and changes nothing else: they keep their id, and
    /// with it their role, chats, files, tokens and sessions. `Conflict` if a live person of this
    /// workspace has the address; the other workspaces are the caller's to check (spec 0237).
    pub(crate) async fn change_email(
        &self,
        tenant: TenantId,
        person: PersonId,
        to: &str,
    ) -> Result<(), DirectoryError> {
        let _guard = self.write.lock().await;
        let rt = self.rt(tenant).await?;
        let to = normalize_email(to);
        let snap = self.snapshot(&rt).await?;
        let address =
            |p: &Record<Person>| normalize_email(p.value.email.as_deref().unwrap_or_default());
        if !snap.live().any(|p| p.value.id == person) {
            return Err(DirectoryError::NotFound);
        }
        if snap
            .live()
            .any(|p| p.value.id != person && address(p) == to)
        {
            return Err(DirectoryError::Conflict);
        }
        let sys = rt.system_ctx();
        self.retry(|| async {
            let view = rt.graph.view(&sys, &Ref::main()).await?;
            let Some(record) = view.record::<Person>(person.into()).await? else {
                return Ok(());
            };
            let mut record = record.into_inner();
            // Erased meanwhile: an address is never put back.
            if record.value.email.is_none() {
                return Ok(());
            }
            record.value.email = Some(to.clone());
            let mut tx = rt
                .graph
                .tx_at(&sys, &ko_kernel::BranchName::main(), view.commit())
                .await?;
            tx.put(record)?;
            tx.commit(
                Cause::System {
                    job: "members".to_owned(),
                },
                "members: change email",
                Vec::new(),
            )
            .await?;
            Ok(())
        })
        .await
    }

    /// The person's email removed from the graph, in one commit that carries an erasure mark, so
    /// the purge rewrites older stored versions of the person too (spec 0208, person erasure).
    /// `Ok(None)` when the person has no email left. The caller queues the purge.
    pub(crate) async fn erase_email(
        &self,
        tenant: TenantId,
        person: PersonId,
        now: DateTime<Utc>,
    ) -> Result<Option<ko_kernel::CommitId>, DirectoryError> {
        let _guard = self.write.lock().await;
        let rt = self.rt(tenant).await?;
        let sys = rt.system_ctx();
        self.retry(|| async {
            let view = rt.graph.view(&sys, &Ref::main()).await?;
            let Some(record) = view.record::<Person>(person.into()).await? else {
                return Ok(None);
            };
            let mut record = record.into_inner();
            if record.value.email.is_none() {
                return Ok(None);
            }
            record.value.email = None;
            let mut tx = rt
                .graph
                .tx_at(&sys, &ko_kernel::BranchName::main(), view.commit())
                .await?;
            tx.put(record.clone())?;
            tx.put_node(
                ko_graph::ErasureMark::text(person, vec![person.into()], now.timestamp_millis())
                    .to_node()?,
            )?;
            let commit = tx
                .commit(
                    Cause::System {
                        job: "members".to_owned(),
                    },
                    "members: erase email",
                    Vec::new(),
                )
                .await?;
            Ok(Some(commit.id))
        })
        .await
    }

    async fn put_extra(
        &self,
        rt: &TenantRuntime,
        person: PersonId,
        extra: &Extra,
        message: &str,
    ) -> Result<(), DirectoryError> {
        let node = extra_node(person, extra)?;
        let sys = rt.system_ctx();
        self.retry(|| async {
            let mut tx = rt.graph.tx(&sys, &ko_kernel::BranchName::main()).await?;
            tx.put_node(node.clone())?;
            tx.commit(
                Cause::System {
                    job: "scim".to_owned(),
                },
                message,
                Vec::new(),
            )
            .await?;
            Ok(())
        })
        .await
    }
}

#[async_trait]
impl Directory for ApiDirectory {
    async fn tenant_for_email(&self, email: &str) -> Result<Option<TenantId>, DirectoryError> {
        Ok(self
            .runtime
            .registry()
            .by_email(email)
            .await
            .map_err(backend)?
            .map(|t| t.id))
    }

    async fn member_by_email(
        &self,
        email: &str,
    ) -> Result<Option<(TenantId, DirUser)>, DirectoryError> {
        self.workspace_of(email).await
    }

    async fn auto_provision(&self, tenant: TenantId) -> Result<bool, DirectoryError> {
        Ok(!self
            .secrets
            .exists(tenant, SCIM_TOKEN)
            .await
            .map_err(backend)?)
    }

    async fn find_user(
        &self,
        tenant: TenantId,
        email: &str,
    ) -> Result<Option<DirUser>, DirectoryError> {
        let rt = self.rt(tenant).await?;
        let snap = self.snapshot(&rt).await?;
        let want = normalize_email(email);
        Ok(snap
            .live()
            .find(|p| normalize_email(p.value.email.as_deref().unwrap_or_default()) == want)
            .map(|p| snap.user(p)))
    }

    async fn get_user(
        &self,
        tenant: TenantId,
        id: PersonId,
    ) -> Result<Option<DirUser>, DirectoryError> {
        let rt = self.rt(tenant).await?;
        let snap = self.snapshot(&rt).await?;
        Ok(snap.live().find(|p| p.value.id == id).map(|p| snap.user(p)))
    }

    async fn list_users(&self, tenant: TenantId) -> Result<Vec<DirUser>, DirectoryError> {
        let rt = self.rt(tenant).await?;
        let snap = self.snapshot(&rt).await?;
        let mut users: Vec<DirUser> = snap.live().map(|p| snap.user(p)).collect();
        users.sort_by(|a, b| a.user_name.cmp(&b.user_name));
        Ok(users)
    }

    async fn create_user(&self, tenant: TenantId, new: NewUser) -> Result<DirUser, DirectoryError> {
        let _guard = self.write.lock().await;
        let rt = self.rt(tenant).await?;
        let snap = self.snapshot(&rt).await?;
        let email = normalize_email(&new.user_name);
        let existing = snap
            .people
            .iter()
            .find(|p| normalize_email(p.value.email.as_deref().unwrap_or_default()) == email);
        let sys = rt.system_ctx();
        let id = match existing {
            Some(p) if !snap.extra(p.value.id).deleted => return Err(DirectoryError::Conflict),
            Some(p) => {
                // Brought back: the same person, with what the provider says now.
                let mut record = p.clone();
                record.value.display_name = new.display_name.clone();
                let id = record.value.id;
                self.retry(|| async {
                    let mut tx = rt.graph.tx(&sys, &ko_kernel::BranchName::main()).await?;
                    tx.put(record.clone())?;
                    tx.commit(
                        Cause::System {
                            job: "scim".to_owned(),
                        },
                        "scim: restore person",
                        Vec::new(),
                    )
                    .await?;
                    Ok(())
                })
                .await?;
                id
            }
            None => {
                let person = Person {
                    id: PersonId::new(),
                    display_name: new.display_name.clone(),
                    email: Some(email.clone()),
                    manager: None,
                    locale: None,
                };
                let id = person.id;
                self.retry(|| async {
                    rt.graph
                        .add_person(&sys, person.clone(), &[ROLE_MEMBER], &[])
                        .await
                        .map(|_| ())
                })
                .await?;
                id
            }
        };
        let mut extra = snap.extra(id);
        extra.deleted = false;
        extra.active = new.active;
        extra.external_id = new.external_id.clone();
        if existing.is_some() || !extra.active || extra.external_id.is_some() {
            self.put_extra(&rt, id, &extra, "scim: create user").await?;
        }
        Ok(DirUser {
            id,
            user_name: email,
            display_name: new.display_name,
            external_id: new.external_id,
            active: new.active,
        })
    }

    async fn update_user(
        &self,
        tenant: TenantId,
        id: PersonId,
        update: UserUpdate,
    ) -> Result<DirUser, DirectoryError> {
        let _guard = self.write.lock().await;
        let rt = self.rt(tenant).await?;
        let snap = self.snapshot(&rt).await?;
        let person = snap
            .live()
            .find(|p| p.value.id == id)
            .ok_or(DirectoryError::NotFound)?
            .clone();
        let mut extra = snap.extra(id);
        let mut changed_extra = false;
        if let Some(active) = update.active {
            changed_extra |= extra.active != active;
            extra.active = active;
        }
        if let Some(ext) = update.external_id.clone() {
            changed_extra |= extra.external_id != ext;
            extra.external_id = ext;
        }
        let mut record = person;
        if let Some(name) = update.display_name
            && name != record.value.display_name
        {
            record.value.display_name = name;
            let sys = rt.system_ctx();
            self.retry(|| async {
                let mut tx = rt.graph.tx(&sys, &ko_kernel::BranchName::main()).await?;
                tx.put(record.clone())?;
                tx.commit(
                    Cause::System {
                        job: "scim".to_owned(),
                    },
                    "scim: update user",
                    Vec::new(),
                )
                .await?;
                Ok(())
            })
            .await?;
        }
        if changed_extra {
            self.put_extra(&rt, id, &extra, "scim: update user").await?;
        }
        Ok(snap_user(&record, &extra))
    }

    async fn delete_user(&self, tenant: TenantId, id: PersonId) -> Result<(), DirectoryError> {
        let _guard = self.write.lock().await;
        let rt = self.rt(tenant).await?;
        let snap = self.snapshot(&rt).await?;
        snap.live()
            .find(|p| p.value.id == id)
            .ok_or(DirectoryError::NotFound)?;
        let mut extra = snap.extra(id);
        extra.deleted = true;
        extra.active = false;
        self.put_extra(&rt, id, &extra, "scim: delete user").await
    }

    async fn list_groups(&self, tenant: TenantId) -> Result<Vec<DirGroup>, DirectoryError> {
        let rt = self.rt(tenant).await?;
        let view = rt
            .graph
            .view(&rt.system_ctx(), &Ref::main())
            .await
            .map_err(backend)?;
        let mut groups: Vec<DirGroup> = view
            .nodes_of_type(&TypeName::new(SCIM_GROUP))
            .await
            .map_err(backend)?
            .into_iter()
            .filter_map(|n| group_of(&n))
            .collect();
        groups.sort_by(|a, b| {
            a.display_name
                .to_lowercase()
                .cmp(&b.display_name.to_lowercase())
        });
        Ok(groups)
    }

    async fn get_group(
        &self,
        tenant: TenantId,
        id: &str,
    ) -> Result<Option<DirGroup>, DirectoryError> {
        let Ok(uuid) = id.parse::<Uuid>() else {
            return Ok(None);
        };
        let rt = self.rt(tenant).await?;
        let view = rt
            .graph
            .view(&rt.system_ctx(), &Ref::main())
            .await
            .map_err(backend)?;
        Ok(view
            .node(NodeId::from_uuid(uuid))
            .await
            .map_err(backend)?
            .filter(|n| n.ty.as_str() == SCIM_GROUP)
            .and_then(|n| group_of(&n)))
    }

    async fn put_group(&self, tenant: TenantId, group: DirGroup) -> Result<(), DirectoryError> {
        let _guard = self.write.lock().await;
        let rt = self.rt(tenant).await?;
        let node = group_node(&group)?;
        let sys = rt.system_ctx();
        self.retry(|| async {
            let mut tx = rt.graph.tx(&sys, &ko_kernel::BranchName::main()).await?;
            tx.put_node(node.clone())?;
            tx.commit(
                Cause::System {
                    job: "scim".to_owned(),
                },
                "scim: put group",
                Vec::new(),
            )
            .await?;
            Ok(())
        })
        .await
    }

    async fn delete_group(&self, tenant: TenantId, id: &str) -> Result<(), DirectoryError> {
        let _guard = self.write.lock().await;
        let uuid: Uuid = id.parse().map_err(|_| DirectoryError::NotFound)?;
        let rt = self.rt(tenant).await?;
        let sys = rt.system_ctx();
        self.retry(|| async {
            let mut tx = rt.graph.tx(&sys, &ko_kernel::BranchName::main()).await?;
            tx.delete_node(NodeId::from_uuid(uuid));
            tx.commit(
                Cause::System {
                    job: "scim".to_owned(),
                },
                "scim: delete group",
                Vec::new(),
            )
            .await?;
            Ok(())
        })
        .await
    }

    async fn set_memberships(
        &self,
        tenant: TenantId,
        person: PersonId,
        roles: &BTreeSet<String>,
        teams: &BTreeSet<String>,
    ) -> Result<(), DirectoryError> {
        let _guard = self.write.lock().await;
        let rt = self.rt(tenant).await?;
        let sys = rt.system_ctx();
        let me: NodeId = person.into();
        self.retry(|| async {
            let view = rt.graph.view(&sys, &Ref::main()).await?;
            let snap_extra = {
                let node = view.node(user_node_id(person)).await?;
                node.map(|n| Extra::from_node(&n))
                    .unwrap_or_else(Extra::fresh)
            };
            let all_roles = view.records::<Role>().await?;
            let all_teams = view.records::<Team>().await?;
            let role_edges = view.out(me, Some(HAS_ROLE)).await?;
            let team_edges = view.out(me, Some(MEMBER_OF)).await?;
            let has_role = |name: &str| {
                role_edges
                    .iter()
                    .any(|(_, n)| n.props.get("name").and_then(Value::as_str) == Some(name))
            };

            let mut tx = rt
                .graph
                .tx_at(&sys, &ko_kernel::BranchName::main(), view.commit())
                .await?;
            let mut granted = snap_extra.clone();
            let mut dirty = false;

            // Roles: add what is wanted and missing; take back only what a group granted
            // earlier (never `member`).
            for name in roles {
                if has_role(name) {
                    continue;
                }
                if let Some(role) = all_roles.iter().find(|r| &r.value.name == name) {
                    tx.link(HAS_ROLE, me, role.value.id.into());
                    granted.scim_roles.insert(name.clone());
                    dirty = true;
                }
            }
            for name in snap_extra.scim_roles.difference(roles) {
                granted.scim_roles.remove(name);
                dirty = true;
                if name == ROLE_MEMBER {
                    continue;
                }
                for (edge, node) in &role_edges {
                    if node.props.get("name").and_then(Value::as_str) == Some(name.as_str()) {
                        tx.unlink(edge.id);
                    }
                }
            }
            // Teams: by name, created when new.
            let team_named = |name: &str| all_teams.iter().find(|t| t.value.name == name);
            let in_team = |name: &str| {
                team_edges
                    .iter()
                    .any(|(_, n)| n.props.get("name").and_then(Value::as_str) == Some(name))
            };
            for name in teams {
                if in_team(name) {
                    continue;
                }
                let id = match team_named(name) {
                    Some(t) => t.value.id,
                    None => {
                        let id = TeamId::new();
                        tx.put(Record::new(Team {
                            id,
                            name: name.clone(),
                        }))?;
                        id
                    }
                };
                tx.link(MEMBER_OF, me, id.into());
                granted.scim_teams.insert(name.clone());
                dirty = true;
            }
            for name in snap_extra.scim_teams.difference(teams) {
                granted.scim_teams.remove(name);
                dirty = true;
                for (edge, node) in &team_edges {
                    if node.props.get("name").and_then(Value::as_str) == Some(name.as_str()) {
                        tx.unlink(edge.id);
                    }
                }
            }
            if dirty {
                tx.put_node(
                    extra_node(person, &granted)
                        .map_err(|e| GraphError::Store(StoreError::Backend(e.to_string())))?,
                )?;
                tx.commit(
                    Cause::System {
                        job: "scim".to_owned(),
                    },
                    "scim: group memberships",
                    Vec::new(),
                )
                .await?;
            }
            Ok(())
        })
        .await
    }
}

fn snap_user(p: &Record<Person>, extra: &Extra) -> DirUser {
    DirUser {
        id: p.value.id,
        user_name: normalize_email(p.value.email.as_deref().unwrap_or_default()),
        display_name: p.value.display_name.clone(),
        external_id: extra.external_id.clone(),
        active: extra.active && !extra.deleted,
    }
}
