//! The `Graph` entry point: principals, views, transactions, bootstrap, merge.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use chrono::Utc;
use ko_kernel::{
    Actor, BranchName, Cause, CommitId, CommitMeta, Edge, HAS_ROLE, KernelType, Label, LabelSet,
    MEMBER_OF, NodeId, Person, PersonId, REPORTS_TO, Record, Role, RoleId, Scope, ScopeId,
    ScopeKind, TeamId, TenantCtx,
};
use ko_policy::{Action, Authorizer, Principal, Resource};
use ko_store::{
    BranchInfo, ChangeSet, Commit, MergeOutcome, MergeResolution, Ref, Store, records_of,
};
use ko_vault::Vault;

use crate::cache::{ScopeCache, ScopeTable, derive_table};
use crate::erase_repin::ReadSet;
use crate::error::GraphError;
use crate::text_search::TextSearch;
use crate::tx::Tx;
use crate::view::View;

pub const ROLE_MEMBER: &str = "member";
pub const ROLE_LEAD: &str = "lead";
pub const ROLE_ADMIN: &str = "admin";
pub const LABEL_CONFIDENTIAL: &str = "confidential";

/// The single door to tenant knowledge.
#[derive(Clone)]
pub struct Graph {
    pub(crate) store: Arc<dyn Store>,
    pub(crate) authorizer: Arc<Authorizer>,
    /// When set, Source content is stored sealed under a per-source key.
    pub(crate) vault: Option<Vault>,
    /// Scope tables by tenant and commit (spec 0107); clones of the graph share it.
    pub(crate) scope_cache: ScopeCache,
    /// The text index `View::search` uses at the head of `main` (spec 0143); none by default.
    pub(crate) text: Option<Arc<dyn TextSearch>>,
}

/// Result of [`Graph::bootstrap`].
#[derive(Debug, Clone)]
pub struct Bootstrap {
    pub commit: Commit,
    pub tenant_scope: ScopeId,
    pub admin: PersonId,
    pub admin_profile_scope: ScopeId,
    pub admin_private_scope: ScopeId,
}

pub(crate) async fn load_scopes(
    store: &dyn Store,
    ctx: &TenantCtx,
    at: &Ref,
) -> Result<BTreeMap<ScopeId, ScopeKind>, GraphError> {
    let scopes = records_of::<Scope>(store, ctx, at).await?;
    Ok(scopes
        .into_iter()
        .map(|r| (r.value.id, r.value.kind))
        .collect())
}

fn commit_cause(ctx: &TenantCtx, job: &str) -> Cause {
    match ctx.actor() {
        Actor::Person(_) => Cause::Human,
        _ => Cause::System {
            job: job.to_owned(),
        },
    }
}

/// Adds a person's nodes and edges to `cs`; returns the (profile, private) scope ids.
fn person_changes(
    cs: &mut ChangeSet,
    person: &Person,
    roles: &[RoleId],
    teams: &[TeamId],
) -> Result<(ScopeId, ScopeId), GraphError> {
    let pid = person.id;
    let node = pid.into();
    cs.put_record(&Record::new(person.clone()))?;
    for r in roles {
        cs.put_edge(Edge::new(HAS_ROLE, node, (*r).into()));
    }
    for t in teams {
        cs.put_edge(Edge::new(MEMBER_OF, node, (*t).into()));
    }
    if let Some(m) = person.manager {
        cs.put_edge(Edge::new(REPORTS_TO, node, m.into()));
    }
    let profile = Scope {
        id: ScopeId::new(),
        kind: ScopeKind::PersonProfile(pid),
        name: format!("profile:{}", person.display_name),
    };
    let private = Scope {
        id: ScopeId::new(),
        kind: ScopeKind::PersonPrivate(pid),
        name: format!("private:{}", person.display_name),
    };
    let ids = (profile.id, private.id);
    cs.put_record(&Record::new(profile))?;
    cs.put_record(&Record::new(private))?;
    Ok(ids)
}

impl Graph {
    pub fn new(store: Arc<dyn Store>, authorizer: Arc<Authorizer>) -> Self {
        Self {
            store,
            authorizer,
            vault: None,
            scope_cache: ScopeCache::default(),
            text: None,
        }
    }

    /// Searches the head of `main` through `text` instead of `Store::search_text`, and tells it
    /// about every commit to `main` this graph makes (see [`TextSearch`]). Any other view (a
    /// branch, an old commit) keeps using the store.
    pub fn with_text_search(mut self, text: Arc<dyn TextSearch>) -> Self {
        self.text = Some(text);
        self
    }

    /// The text search seam, if one was set.
    pub fn text_search(&self) -> Option<&Arc<dyn TextSearch>> {
        self.text.as_ref()
    }

    /// Tells the text index about a commit to `main` made by this process.
    pub(crate) async fn text_committed(&self, ctx: &TenantCtx, commit: &Commit) {
        if let Some(t) = &self.text {
            t.committed(ctx, commit).await;
        }
    }

    /// Uses `cache` for scope tables instead of a private one, so graphs made one after the
    /// other over the same store (a worker that builds a `Graph` per job) share it. The cache
    /// must be used with one store only: its key names the tenant and the commit, not the store.
    pub fn with_scope_cache(mut self, cache: ScopeCache) -> Self {
        self.scope_cache = cache;
        self
    }

    /// The scope-table cache of this graph (shared with its clones).
    pub fn scope_cache(&self) -> &ScopeCache {
        &self.scope_cache
    }

    /// The scope table at `commit`: from the cache, else loaded from the store once and kept.
    pub(crate) async fn scopes_at(
        &self,
        ctx: &TenantCtx,
        commit: &CommitId,
    ) -> Result<ScopeTable, GraphError> {
        let (hit, epoch) = self.scope_cache.get(ctx.tenant(), commit);
        if let Some(table) = hit {
            return Ok(table);
        }
        let loaded = load_scopes(&*self.store, ctx, &Ref::Commit(commit.clone())).await?;
        Ok(self
            .scope_cache
            .insert(ctx.tenant(), commit, epoch, Arc::new(loaded)))
    }

    /// Caches the scope table of `commit`, which this process just made by committing `derived`
    /// (the parent's table with the commit's own Scope changes applied, see
    /// [`derive_table`]) on top of exactly `parent`. Nothing is cached unless the store reports
    /// `parent` as the commit's only parent, and the insert is refused if the tenant was
    /// forgotten since `epoch` was read (a purge).
    pub(crate) fn note_commit(
        &self,
        ctx: &TenantCtx,
        epoch: u64,
        parent: &CommitId,
        commit: &Commit,
        derived: Option<ScopeTable>,
    ) {
        let Some(table) = derived else { return };
        if commit.parents.as_slice() != std::slice::from_ref(parent) || commit.id == *parent {
            return;
        }
        self.scope_cache
            .insert(ctx.tenant(), &commit.id, epoch, table);
    }

    /// For a commit made straight on the store at the head `parent`: the table to derive from,
    /// if the cache holds it (nothing is loaded for it), and the epoch to insert with.
    pub(crate) fn parent_table(
        &self,
        ctx: &TenantCtx,
        parent: &CommitId,
    ) -> (Option<ScopeTable>, u64) {
        self.scope_cache.get(ctx.tenant(), parent)
    }

    /// Stores Source content sealed under a per-source key from `vault` (see
    /// [`Graph::erase_source`]). Without a vault, sources are stored as given.
    pub fn with_vault(mut self, vault: Vault) -> Self {
        self.vault = Some(vault);
        self
    }

    /// Creates the tenant's graph with: the Tenant scope, roles member/lead/admin (admin and
    /// lead cleared for "confidential"), and `admin` as a Person with role admin plus their
    /// PersonProfile and PersonPrivate scopes. Fails with `Store(GraphExists)` if present.
    pub async fn bootstrap(&self, ctx: &TenantCtx, admin: Person) -> Result<Bootstrap, GraphError> {
        if let Some(m) = admin.manager {
            // No other person exists yet in a fresh graph.
            return Err(GraphError::UnknownPerson(m));
        }
        let confidential = LabelSet::from_labels([Label::new(LABEL_CONFIDENTIAL)?]);
        let mk_role = |name: &str, clearances: LabelSet| Role {
            id: RoleId::new(),
            name: name.to_owned(),
            clearances,
        };
        let member = mk_role(ROLE_MEMBER, LabelSet::empty());
        let lead = mk_role(ROLE_LEAD, confidential.clone());
        let admin_role = mk_role(ROLE_ADMIN, confidential);
        let tenant = Scope {
            id: ScopeId::new(),
            kind: ScopeKind::Tenant,
            name: "tenant".to_owned(),
        };
        let tenant_scope = tenant.id;
        let admin_id = admin.id;

        let mut cs = ChangeSet::new();
        cs.put_record(&Record::new(tenant))?;
        let admin_role_id = admin_role.id;
        for r in [member, lead, admin_role] {
            cs.put_record(&Record::new(r))?;
        }
        let (admin_profile_scope, admin_private_scope) =
            person_changes(&mut cs, &admin, &[admin_role_id], &[])?;

        let meta = |message: &str| CommitMeta {
            actor: ctx.actor().clone(),
            cause: Cause::System {
                job: "bootstrap".to_owned(),
            },
            message: message.to_owned(),
            derived_from: Vec::new(),
            at: Utc::now(),
        };
        let root = self.store.create_graph(ctx, meta("create graph")).await?;
        let commit = self
            .store
            .commit(
                ctx,
                &BranchName::main(),
                Some(&root.id),
                cs,
                meta("bootstrap tenant"),
            )
            .await?;
        Ok(Bootstrap {
            commit,
            tenant_scope,
            admin: admin_id,
            admin_profile_scope,
            admin_private_scope,
        })
    }

    /// Adds a person with roles (by name), teams, optional manager, and their two personal
    /// scopes. Requires `Action::Admin`. Role names that do not exist are `UnknownRole`.
    pub async fn add_person(
        &self,
        ctx: &TenantCtx,
        person: Person,
        roles: &[&str],
        teams: &[TeamId],
    ) -> Result<Commit, GraphError> {
        let main = Ref::main();
        let head = self.store.resolve(ctx, &main).await?;
        let at = Ref::Commit(head.clone());
        let principal = self.principal(ctx, &at).await?;
        self.authorizer
            .authorize(&principal, Action::Admin, &Resource::of_type("Person"), ())?;

        let by_name: HashMap<String, RoleId> = records_of::<Role>(&*self.store, ctx, &at)
            .await?
            .into_iter()
            .map(|r| (r.value.name, r.value.id))
            .collect();
        let role_ids = roles
            .iter()
            .map(|n| {
                by_name
                    .get(*n)
                    .copied()
                    .ok_or_else(|| GraphError::UnknownRole((*n).to_owned()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if let Some(m) = person.manager
            && self.store.get_node(ctx, &at, m.into()).await?.is_none()
        {
            return Err(GraphError::UnknownPerson(m));
        }
        let (parent_table, epoch) = self.parent_table(ctx, &head);
        let mut cs = ChangeSet::new();
        person_changes(&mut cs, &person, &role_ids, teams)?;
        let derived = parent_table.and_then(|t| derive_table(&t, &cs));
        let meta = CommitMeta {
            actor: ctx.actor().clone(),
            cause: commit_cause(ctx, "add_person"),
            // The id, never the name: the ledger outlives an erasure (spec 0218).
            message: format!("add person {}", person.id),
            derived_from: Vec::new(),
            at: Utc::now(),
        };
        let commit = self
            .store
            .commit(ctx, &BranchName::main(), Some(&head), cs, meta)
            .await?;
        self.note_commit(ctx, epoch, &head, &commit, derived);
        self.text_committed(ctx, &commit).await;
        Ok(commit)
    }

    /// Builds the principal for `ctx.actor()` from the graph at `at`.
    pub async fn principal(&self, ctx: &TenantCtx, at: &Ref) -> Result<Principal, GraphError> {
        self.principal_reading(ctx, at, None).await
    }

    /// The one function that builds a principal: `principal` calls it with no read set, the
    /// erase calls it with its own (spec 0187), so what the erase records as read is exactly
    /// what the principal was built from and the two cannot drift apart. Every store read here
    /// goes through `edges_out`/`edges_in` (listings) or is recorded with `reads.node` (by id).
    pub(crate) async fn principal_reading(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        reads: Option<&mut ReadSet>,
    ) -> Result<Principal, GraphError> {
        let person = match ctx.actor() {
            Actor::System | Actor::Connector { .. } => return Ok(Principal::system()),
            Actor::Skill(_) => {
                return Ok(Principal {
                    person: None,
                    roles: BTreeSet::new(),
                    teams: BTreeSet::new(),
                    clearances: LabelSet::empty(),
                    reports: BTreeSet::new(),
                    system: false,
                });
            }
            Actor::Person(p) => *p,
            Actor::Agent { on_behalf_of, .. } => *on_behalf_of,
        };
        let mut scratch = ReadSet::default();
        let reads = reads.unwrap_or(&mut scratch);
        let at = Ref::Commit(self.store.resolve(ctx, at).await?);
        reads.node(person.into());
        if self
            .store
            .get_node(ctx, &at, person.into())
            .await?
            .is_none()
        {
            return Err(GraphError::UnknownPerson(person));
        }
        let mut principal = Principal::person(person);
        // The role node of each `has_role` edge is read by id; the edge listing records both
        // of its ends, so it is in the read set too.
        for edge in self
            .edges_out(ctx, &at, person.into(), Some(HAS_ROLE), reads)
            .await?
        {
            let Some(node) = self.store.get_node(ctx, &at, edge.to).await? else {
                continue;
            };
            if node.ty.as_str() != Role::TYPE {
                continue;
            }
            let role: Record<Role> = Record::from_node(&node)?;
            principal.clearances = principal.clearances.union(&role.value.clearances);
            principal.roles.insert(role.value.name);
        }
        for edge in self
            .edges_out(ctx, &at, person.into(), Some(MEMBER_OF), reads)
            .await?
        {
            principal.teams.insert(edge.to.into());
        }
        // Transitive reports: anyone who reaches `person` via reports_to.
        let mut frontier: Vec<NodeId> = vec![person.into()];
        let mut seen: BTreeSet<NodeId> = BTreeSet::from([person.into()]);
        while let Some(next) = frontier.pop() {
            for edge in self
                .edges_in(ctx, &at, next, Some(REPORTS_TO), reads)
                .await?
            {
                if seen.insert(edge.from) {
                    principal.reports.insert(edge.from.into());
                    frontier.push(edge.from);
                }
            }
        }
        Ok(principal)
    }

    /// A read view for `ctx`'s principal, pinned to the commit `at` resolves to now.
    pub async fn view(&self, ctx: &TenantCtx, at: &Ref) -> Result<View, GraphError> {
        let on_main = opened_at_main(at);
        let at = Ref::Commit(self.store.resolve(ctx, at).await?);
        let principal = self.principal(ctx, &at).await?;
        self.view_at(ctx, &at, principal, on_main).await
    }

    /// A read view for an explicit principal (packs, skills acting for an audience).
    pub async fn view_as(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        principal: Principal,
    ) -> Result<View, GraphError> {
        self.view_at(ctx, at, principal, opened_at_main(at)).await
    }

    /// `on_main`: the caller asked for the branch `main` (not a pinned commit, not another
    /// branch), so the view may take search candidates from the text index of `main`.
    async fn view_at(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        principal: Principal,
        on_main: bool,
    ) -> Result<View, GraphError> {
        let commit = self.store.resolve(ctx, at).await?;
        let scopes = self.scopes_at(ctx, &commit).await?;
        Ok(View::new(
            self.clone(),
            ctx.clone(),
            commit,
            principal,
            scopes,
            on_main,
        ))
    }

    /// Starts a governed write on `branch`.
    pub async fn tx(&self, ctx: &TenantCtx, branch: &BranchName) -> Result<Tx, GraphError> {
        Tx::start(self.clone(), ctx.clone(), branch.clone()).await
    }

    /// A governed write pinned to a known commit: `commit` fails with `Store(HeadMoved)`
    /// unless the branch head still equals `expected_head`.
    pub async fn tx_at(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        expected_head: &CommitId,
    ) -> Result<Tx, GraphError> {
        Tx::start_at(
            self.clone(),
            ctx.clone(),
            branch.clone(),
            expected_head.clone(),
            None,
        )
        .await
    }

    /// A write performed by the system on behalf of `actor`, after the caller has verified
    /// that `actor` is entitled to it. Authorization is evaluated as the system; the commit's
    /// `CommitMeta.actor` is `actor`. `system_ctx` must be a system ctx (`NotSystem` otherwise).
    /// Main-branch governance (agents/skills, ontology) is evaluated against `actor`.
    pub async fn tx_on_behalf(
        &self,
        system_ctx: &TenantCtx,
        branch: &BranchName,
        actor: Actor,
    ) -> Result<Tx, GraphError> {
        if !matches!(system_ctx.actor(), Actor::System) {
            return Err(GraphError::NotSystem);
        }
        let head = self
            .store
            .resolve(system_ctx, &Ref::Branch(branch.clone()))
            .await?;
        Tx::start_at(
            self.clone(),
            system_ctx.clone(),
            branch.clone(),
            head,
            Some(actor),
        )
        .await
    }

    /// Like [`Graph::tx_on_behalf`], pinned to a known commit: `commit` fails with
    /// `Store(HeadMoved)` unless the branch head still equals `expected_head`. For callers
    /// that decide what to write from a read at that commit.
    pub async fn tx_on_behalf_at(
        &self,
        system_ctx: &TenantCtx,
        branch: &BranchName,
        actor: Actor,
        expected_head: &CommitId,
    ) -> Result<Tx, GraphError> {
        if !matches!(system_ctx.actor(), Actor::System) {
            return Err(GraphError::NotSystem);
        }
        Tx::start_at(
            self.clone(),
            system_ctx.clone(),
            branch.clone(),
            expected_head.clone(),
            Some(actor),
        )
        .await
    }

    pub async fn create_branch(
        &self,
        ctx: &TenantCtx,
        name: &BranchName,
        from: &Ref,
    ) -> Result<BranchInfo, GraphError> {
        Ok(self.store.create_branch(ctx, name, from).await?)
    }

    /// Requires `Action::Merge` (system principals pass).
    pub async fn merge(
        &self,
        ctx: &TenantCtx,
        source: &BranchName,
        target: &BranchName,
        resolutions: &[MergeResolution],
        message: &str,
    ) -> Result<MergeOutcome, GraphError> {
        let principal = self.principal(ctx, &Ref::main()).await?;
        self.authorizer
            .authorize(&principal, Action::Merge, &Resource::of_type("Branch"), ())?;
        let meta = CommitMeta {
            actor: ctx.actor().clone(),
            cause: commit_cause(ctx, "merge"),
            message: message.to_owned(),
            derived_from: Vec::new(),
            at: Utc::now(),
        };
        Ok(self
            .store
            .merge(ctx, source, target, resolutions, meta)
            .await?)
    }

    /// Escape hatch for engines that run as the system (belief recomputation, pack builds).
    /// Callers must hold a ctx whose actor is `Actor::System`; otherwise `NotSystem`.
    pub fn system_store(&self, ctx: &TenantCtx) -> Result<Arc<dyn Store>, GraphError> {
        match ctx.actor() {
            Actor::System => Ok(self.store.clone()),
            _ => Err(GraphError::NotSystem),
        }
    }

    pub fn authorizer(&self) -> &Arc<Authorizer> {
        &self.authorizer
    }
}

/// Whether `at` names the branch `main` itself.
fn opened_at_main(at: &Ref) -> bool {
    matches!(at, Ref::Branch(b) if b.is_main())
}
