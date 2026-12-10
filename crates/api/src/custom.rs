//! Customisation as data: settings, keys, themes and layouts, personal, team and
//! organisation (spec 0098, ADR 0015 layer 1 and decision 4, server side).
//!
//! No code runs here or in the app because of an item. An item is JSON that passes the
//! allow-list of its kind (`schema.rs`); the UI applies it with its own components and tokens.
//!
//! - **Storage.** Items are `CustomItem` nodes in the tenant's graph on `main`, labelled
//!   `internal` (only the system principal reads them, so the generic node, search and export
//!   routes never show them) and written with the caller as the commit's actor. The graph is
//!   the one store every backend persists, so items survive a restart wherever the graph does.
//!   A member's choice to use a team item is a `CustomEnable` node. Every read and write takes
//!   the caller's `&TenantCtx`; the tenant graph is the only thing reached.
//! - **Visibility.** Computed here from the caller's principal: personal items only for their
//!   author, team items for members of the team (and tenant admins, who may remove them),
//!   organisation items for everyone. Anything else is a 404 identical to a missing item.
//! - **Audit.** Sharing, organisation changes and mandatory changes put an `AuditEntry` node
//!   in the same commit as the change: who, item id, version, hash, scope. Never the content.

pub mod schema;

use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::extract::Path;
use axum::http::{HeaderMap, StatusCode};
use chrono::{DateTime, SecondsFormat, Utc};
use ko_graph::{ErasureMark, GraphError};
use ko_kernel::{
    Actor, BranchName, Cause, CommitId, Label, LabelSet, Node, NodeId, PersonId, TeamId, TenantCtx,
    TypeName,
};
use ko_policy::{Action, Resource};
use ko_store::{Ref, StoreError};
use ko_worker::TenantRuntime;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub use schema::{Invalid, Kind, MAX_CONTENT_BYTES, MAX_NAME_CHARS};

use crate::audit::AUDIT_TYPE;
use crate::auth::{ApiJson, ApiQuery, Authed};
use crate::error::ApiError;

type ApiResult<T> = Result<T, ApiError>;

/// Node type of an item.
pub const ITEM_TYPE: &str = "CustomItem";
/// Node type of "this member uses this team item".
pub const ENABLE_TYPE: &str = "CustomEnable";

/// Namespaces of the deterministic node ids.
const COPY_NS: Uuid = Uuid::from_u128(0x6b6f_2d63_7573_742d_636f_7079_0000_0001);
const ENABLE_NS: Uuid = Uuid::from_u128(0x6b6f_2d63_7573_742d_656e_626c_0000_0001);

const ROLE_LEAD: &str = "lead";
/// Tries at one write when the branch head moves under it.
const WRITE_TRIES: usize = 8;

/// Where an item applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Personal,
    Team(TeamId),
    Org,
}

impl Scope {
    fn render(self) -> String {
        match self {
            Scope::Personal => "personal".to_owned(),
            Scope::Team(t) => format!("team:{t}"),
            Scope::Org => "org".to_owned(),
        }
    }

    fn parse(s: &str) -> Option<Scope> {
        match s {
            "personal" => Some(Scope::Personal),
            "org" => Some(Scope::Org),
            _ => s.strip_prefix("team:")?.parse().ok().map(Scope::Team),
        }
    }
}

/// What can go wrong, before it becomes an HTTP answer.
#[derive(Debug, thiserror::Error)]
pub enum CustomError {
    #[error("not found")]
    NotFound,
    #[error("not permitted")]
    Forbidden,
    #[error("not a member of that team")]
    NotInTeam,
    #[error("invalid item at {}: {}", .0.path, .0.reason)]
    Invalid(Invalid),
    #[error("If-Match is required to update an item")]
    IfMatchRequired,
    #[error("version mismatch (current {current})")]
    VersionMismatch { current: u64 },
    #[error("mandatory items cannot be turned off")]
    Mandatory,
    #[error("{1}")]
    Conflict(&'static str, &'static str),
    #[error("the branch head kept moving")]
    Busy,
    #[error("graph: {0}")]
    Graph(#[from] GraphError),
    #[error("a stored item is malformed")]
    Corrupt,
}

impl From<Invalid> for CustomError {
    fn from(i: Invalid) -> Self {
        CustomError::Invalid(i)
    }
}

impl From<CustomError> for ApiError {
    fn from(e: CustomError) -> Self {
        match e {
            CustomError::NotFound => ApiError::not_found(),
            CustomError::Forbidden => ApiError::forbidden(),
            CustomError::NotInTeam => ApiError::new(
                StatusCode::FORBIDDEN,
                "not_in_team",
                "you can only share with a team you are in",
            ),
            CustomError::Invalid(i) => ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_item",
                "the item is not valid",
            )
            .with_details(json!({ "path": i.path, "reason": i.reason })),
            CustomError::IfMatchRequired => ApiError::new(
                StatusCode::PRECONDITION_REQUIRED,
                "if_match_required",
                "send If-Match with the version you are replacing",
            ),
            CustomError::VersionMismatch { current } => ApiError::new(
                StatusCode::PRECONDITION_FAILED,
                "version_mismatch",
                "the item has changed; read it again",
            )
            .with_details(json!({ "current_version": current })),
            CustomError::Mandatory => ApiError::conflict(
                "mandatory",
                "this item is set by your organisation and cannot be turned off",
            ),
            CustomError::Conflict(code, message) => ApiError::conflict(code, message),
            CustomError::Busy => {
                tracing::error!("customisation write: head kept moving");
                ApiError::internal()
            }
            CustomError::Graph(e) => e.into(),
            CustomError::Corrupt => {
                tracing::error!("customisation: malformed stored item");
                ApiError::internal()
            }
        }
    }
}

type CResult<T> = Result<T, CustomError>;

// ------------------------------------------------------------------ the stored item

/// One stored item.
#[derive(Debug, Clone)]
pub struct Item {
    pub id: Uuid,
    pub kind: Kind,
    pub name: String,
    pub scope: Scope,
    /// `None` once the author has been erased.
    pub author: Option<PersonId>,
    pub version: u64,
    pub content: Value,
    pub content_sha256: String,
    pub mandatory: bool,
    pub updated_at: DateTime<Utc>,
    /// For a team copy: the personal item and version it was shared from.
    pub source: Option<(Uuid, u64)>,
}

/// SHA-256 (lowercase hex) of the content as compact JSON with object keys sorted. Content
/// holds no floats, so the text is the same wherever it is produced.
pub fn content_hash(content: &Value) -> String {
    fn write(v: &Value, out: &mut String) {
        match v {
            Value::Object(m) => {
                let sorted: BTreeMap<&String, &Value> = m.iter().collect();
                out.push('{');
                for (i, (k, v)) in sorted.into_iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&Value::String(k.clone()).to_string());
                    out.push(':');
                    write(v, out);
                }
                out.push('}');
            }
            Value::Array(a) => {
                out.push('[');
                for (i, v) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write(v, out);
                }
                out.push(']');
            }
            other => out.push_str(&other.to_string()),
        }
    }
    let mut text = String::new();
    write(content, &mut text);
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

fn internal() -> CResult<LabelSet> {
    Label::new("internal")
        .map(|l| LabelSet::from_labels([l]))
        .map_err(|_| CustomError::Corrupt)
}

impl Item {
    fn to_node(&self) -> CResult<Node> {
        let mut props = BTreeMap::new();
        props.insert("kind".to_owned(), json!(self.kind.as_str()));
        props.insert("name".to_owned(), json!(self.name));
        props.insert("scope".to_owned(), json!(self.scope.render()));
        props.insert("author".to_owned(), json!(self.author));
        props.insert("version".to_owned(), json!(self.version));
        props.insert("content".to_owned(), self.content.clone());
        props.insert("content_sha256".to_owned(), json!(self.content_sha256));
        props.insert("mandatory".to_owned(), json!(self.mandatory));
        props.insert(
            "updated_at".to_owned(),
            json!(self.updated_at.to_rfc3339_opts(SecondsFormat::Nanos, true)),
        );
        props.insert(
            "source_item".to_owned(),
            json!(self.source.map(|(i, _)| i.to_string())),
        );
        props.insert(
            "source_version".to_owned(),
            json!(self.source.map(|(_, v)| v)),
        );
        Ok(Node {
            id: NodeId::from_uuid(self.id),
            ty: TypeName::new(ITEM_TYPE),
            props,
            labels: internal()?,
            scopes: BTreeSet::new(),
        })
    }

    fn from_node(node: &Node) -> Option<Item> {
        let p = &node.props;
        let text = |k: &str| p.get(k).and_then(Value::as_str);
        let source = match (text("source_item"), p.get("source_version")) {
            (Some(i), Some(v)) => Some((i.parse().ok()?, v.as_u64()?)),
            _ => None,
        };
        Some(Item {
            id: node.id.as_uuid(),
            kind: Kind::parse(text("kind")?)?,
            name: text("name")?.to_owned(),
            scope: Scope::parse(text("scope")?)?,
            author: text("author").and_then(|a| a.parse().ok()),
            version: p.get("version")?.as_u64()?,
            content: p.get("content")?.clone(),
            content_sha256: text("content_sha256")?.to_owned(),
            mandatory: p.get("mandatory")?.as_bool()?,
            updated_at: DateTime::parse_from_rfc3339(text("updated_at")?)
                .ok()?
                .with_timezone(&Utc),
            source,
        })
    }
}

fn enable_id(person: PersonId, item: Uuid) -> NodeId {
    let mut bytes = person.as_uuid().as_bytes().to_vec();
    bytes.extend_from_slice(item.as_bytes());
    NodeId::from_uuid(Uuid::new_v5(&ENABLE_NS, &bytes))
}

fn enable_node(person: PersonId, item: Uuid) -> CResult<Node> {
    let mut props = BTreeMap::new();
    props.insert("person".to_owned(), json!(person));
    props.insert("item".to_owned(), json!(item.to_string()));
    Ok(Node {
        id: enable_id(person, item),
        ty: TypeName::new(ENABLE_TYPE),
        props,
        labels: internal()?,
        scopes: BTreeSet::new(),
    })
}

fn audit_node(by: PersonId, action: &str, detail: Value) -> CResult<Node> {
    let mut props = BTreeMap::new();
    props.insert("action".to_owned(), json!(action));
    props.insert("by".to_owned(), json!(by));
    props.insert("detail".to_owned(), detail);
    Ok(Node {
        id: NodeId::new(),
        ty: TypeName::new(AUDIT_TYPE),
        props,
        labels: internal()?,
        scopes: BTreeSet::new(),
    })
}

// ------------------------------------------------------------------ reading and writing

/// Everything the tenant has stored, at one commit.
struct Snapshot {
    items: BTreeMap<Uuid, Item>,
    /// `(person, team item)` pairs.
    enables: BTreeSet<(PersonId, Uuid)>,
}

/// One write: nodes to put, nodes to delete, audit entries, and the answer.
struct Plan<T> {
    put: Vec<Node>,
    delete: Vec<NodeId>,
    audit: Vec<(&'static str, Value)>,
    out: T,
}

impl<T> Plan<T> {
    fn new(out: T) -> Self {
        Self {
            put: Vec::new(),
            delete: Vec::new(),
            audit: Vec::new(),
            out,
        }
    }
}

/// The system context of `rt`, once `ctx` is known to be a context of the same tenant.
fn guard(rt: &TenantRuntime, ctx: &TenantCtx) -> CResult<TenantCtx> {
    if ctx.tenant() != rt.tenant.id {
        return Err(CustomError::NotFound);
    }
    Ok(rt.system_ctx())
}

async fn snapshot(view: &ko_graph::View) -> CResult<Snapshot> {
    let mut items = BTreeMap::new();
    let mut unreadable = 0;
    for n in view.nodes_of_type(&TypeName::new(ITEM_TYPE)).await? {
        let node = n.into_inner();
        match Item::from_node(&node) {
            Some(item) => {
                items.insert(item.id, item);
            }
            None => unreadable += 1,
        }
    }
    let mut enables = BTreeSet::new();
    for n in view.nodes_of_type(&TypeName::new(ENABLE_TYPE)).await? {
        let node = n.into_inner();
        let person = node
            .props
            .get("person")
            .and_then(|v| v.as_str()?.parse().ok());
        let item = node
            .props
            .get("item")
            .and_then(|v| v.as_str()?.parse().ok());
        if let (Some(p), Some(i)) = (person, item) {
            enables.insert((p, i));
        }
    }
    if unreadable > 0 {
        tracing::warn!(unreadable, "customisation: unreadable stored items");
    }
    Ok(Snapshot { items, enables })
}

/// Reads the tenant's items as the system principal (items are `internal`).
async fn read(rt: &TenantRuntime, ctx: &TenantCtx) -> CResult<Snapshot> {
    let sys = guard(rt, ctx)?;
    let view = rt.graph.view(&sys, &Ref::main()).await?;
    snapshot(&view).await
}

/// Decides from a snapshot and writes the result in one commit pinned to the snapshot's head;
/// if the head moved, decides again on the new state. `decide` is where every check lives, so
/// a check never runs against stale state (this is what makes `If-Match` exact).
async fn write<T>(
    rt: &TenantRuntime,
    ctx: &TenantCtx,
    message: &str,
    decide: impl FnMut(&Snapshot) -> CResult<Plan<T>>,
) -> CResult<T> {
    write_with_commit(rt, ctx, message, decide)
        .await
        .map(|(out, _)| out)
}

/// [`write`], also returning the commit it made (`None` when the plan changed nothing).
async fn write_with_commit<T>(
    rt: &TenantRuntime,
    ctx: &TenantCtx,
    message: &str,
    mut decide: impl FnMut(&Snapshot) -> CResult<Plan<T>>,
) -> CResult<(T, Option<CommitId>)> {
    let sys = guard(rt, ctx)?;
    let Actor::Person(by) = ctx.actor().clone() else {
        return Err(CustomError::Forbidden);
    };
    for _ in 0..WRITE_TRIES {
        let view = rt.graph.view(&sys, &Ref::main()).await?;
        let snap = snapshot(&view).await?;
        let plan = decide(&snap)?;
        if plan.put.is_empty() && plan.delete.is_empty() && plan.audit.is_empty() {
            return Ok((plan.out, None));
        }
        let message = if plan.audit.is_empty() {
            message.to_owned()
        } else {
            audit_message(&plan.audit)
        };
        let mut tx = rt
            .graph
            .tx_on_behalf_at(
                &sys,
                &BranchName::main(),
                ctx.actor().clone(),
                view.commit(),
            )
            .await?;
        for node in plan.put {
            tx.put_node(node)?;
        }
        for id in plan.delete {
            tx.delete_node(id);
        }
        for (action, detail) in plan.audit {
            tx.put_node(audit_node(by, action, detail)?)?;
        }
        match tx
            .commit_at(Cause::Human, &message, Vec::new(), Utc::now())
            .await
        {
            Err(GraphError::Store(StoreError::HeadMoved { .. })) => continue,
            Err(e) => return Err(e.into()),
            Ok(commit) => return Ok((plan.out, Some(commit.id))),
        }
    }
    Err(CustomError::Busy)
}

/// The ledger line of a commit with audit entries (`GET /v1/audit` shows commit messages):
/// the actions with item id, version, hash and scope. Never a name or content.
fn audit_message(entries: &[(&'static str, Value)]) -> String {
    let parts: Vec<String> = entries
        .iter()
        .map(|(action, d)| {
            let f = |k: &str| {
                d.get(k)
                    .map(|v| v.as_str().map_or(v.to_string(), str::to_owned))
            };
            format!(
                "{action} item={} version={} sha256={} scope={}",
                f("item").unwrap_or_default(),
                f("version").unwrap_or_default(),
                f("content_sha256").unwrap_or_default(),
                f("scope").unwrap_or_default(),
            )
        })
        .collect();
    format!("audit: {}", parts.join("; "))
}

// ------------------------------------------------------------------ who is asking

struct Who {
    person: PersonId,
    teams: BTreeSet<TeamId>,
    admin: bool,
    lead: bool,
}

impl Who {
    async fn of(auth: &Authed) -> CResult<Who> {
        let view = auth.rt.graph.view(&auth.ctx(), &Ref::main()).await?;
        let principal = view.principal();
        let admin = auth
            .rt
            .graph
            .authorizer()
            .authorize(
                principal,
                Action::Admin,
                &Resource::of_type("Connector"),
                (),
            )
            .is_ok();
        Ok(Who {
            person: auth.identity.person,
            teams: principal.teams.clone(),
            admin,
            lead: principal.roles.contains(ROLE_LEAD),
        })
    }

    /// Whether the caller may see the item at all. Not seeing it is a 404.
    fn sees(&self, item: &Item) -> bool {
        match item.scope {
            Scope::Personal => item.author == Some(self.person),
            Scope::Team(t) => self.teams.contains(&t) || self.admin,
            Scope::Org => true,
        }
    }

    fn may_remove(&self, item: &Item) -> bool {
        match item.scope {
            Scope::Personal => item.author == Some(self.person),
            Scope::Team(t) => {
                item.author == Some(self.person)
                    || self.admin
                    || (self.lead && self.teams.contains(&t))
            }
            Scope::Org => self.admin,
        }
    }
}

fn find<'a>(snap: &'a Snapshot, who: &Who, id: Uuid) -> CResult<&'a Item> {
    snap.items
        .get(&id)
        .filter(|i| who.sees(i))
        .ok_or(CustomError::NotFound)
}

fn item_id(raw: &str) -> CResult<Uuid> {
    raw.parse().map_err(|_| CustomError::NotFound)
}

// ------------------------------------------------------------------ JSON views

fn item_json(item: &Item, content: bool, enabled: Option<bool>) -> Value {
    let mut v = json!({
        "id": item.id,
        "kind": item.kind.as_str(),
        "name": item.name,
        "scope": item.scope.render(),
        "author": item.author,
        "version": item.version,
        "content_sha256": item.content_sha256,
        "mandatory": item.mandatory,
        "updated_at": item.updated_at.to_rfc3339_opts(SecondsFormat::Nanos, true),
    });
    if let Some(map) = v.as_object_mut() {
        if content {
            map.insert("content".to_owned(), item.content.clone());
        }
        if let Some((i, ver)) = item.source {
            map.insert(
                "shared_from".to_owned(),
                json!({ "item": i, "version": ver }),
            );
        }
        if let Some(e) = enabled {
            map.insert("enabled".to_owned(), json!(e));
        }
    }
    v
}

fn enabled_for(snap: &Snapshot, who: &Who, item: &Item) -> Option<bool> {
    matches!(item.scope, Scope::Team(_)).then(|| snap.enables.contains(&(who.person, item.id)))
}

fn at_content(mut i: Invalid) -> CustomError {
    i.path = format!("/content{}", i.path);
    CustomError::Invalid(i)
}

fn pointer(path: &str, reason: &'static str) -> CustomError {
    CustomError::Invalid(Invalid {
        path: path.to_owned(),
        reason,
    })
}

// ------------------------------------------------------------------ routes

/// `GET /v1/custom/items?scope=&kind=`: what the caller can see, without content.
#[derive(Deserialize)]
pub struct ListParams {
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    kind: Option<String>,
}

pub async fn list(auth: Authed, ApiQuery(p): ApiQuery<ListParams>) -> ApiResult<Json<Value>> {
    let who = Who::of(&auth).await?;
    let kind = match p.kind.as_deref() {
        None | Some("") => None,
        Some(k) => Some(Kind::parse(k).ok_or_else(|| ApiError::bad_request("unknown kind"))?),
    };
    // `personal`, `org`, `team` (any of the caller's teams) or `team:<id>`.
    let scope = match p.scope.as_deref() {
        None | Some("") => None,
        Some("team") => Some(None),
        Some(s) => Some(Some(
            Scope::parse(s).ok_or_else(|| ApiError::bad_request("unknown scope"))?,
        )),
    };
    let snap = read(&auth.rt, &auth.ctx()).await?;
    let mut rows: Vec<&Item> = snap
        .items
        .values()
        .filter(|i| who.sees(i))
        .filter(|i| kind.is_none_or(|k| i.kind == k))
        .filter(|i| match scope {
            None => true,
            Some(None) => matches!(i.scope, Scope::Team(_)),
            Some(Some(s)) => i.scope == s,
        })
        .collect();
    rows.sort_by(|a, b| (a.kind, &a.name, a.id).cmp(&(b.kind, &b.name, b.id)));
    Ok(Json(json!({
        "items": rows.iter().map(|i| item_json(i, false, enabled_for(&snap, &who, i))).collect::<Vec<_>>(),
    })))
}

/// `GET /v1/custom/items/{id}`.
pub async fn get(auth: Authed, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let who = Who::of(&auth).await?;
    let id = item_id(&id)?;
    let snap = read(&auth.rt, &auth.ctx()).await?;
    let item = find(&snap, &who, id)?;
    Ok(Json(item_json(item, true, enabled_for(&snap, &who, item))))
}

fn if_match(headers: &HeaderMap) -> CResult<Option<u64>> {
    let Some(raw) = headers.get("if-match") else {
        return Ok(None);
    };
    let text = raw
        .to_str()
        .map_err(|_| pointer("/if-match", "must be the version number"))?
        .trim();
    let text = text.strip_prefix("W/").unwrap_or(text).trim_matches('"');
    text.parse()
        .map(Some)
        .map_err(|_| pointer("/if-match", "must be the version number"))
}

/// `PUT /v1/custom/items/{id}`: creates the item (version 1) or replaces it with the next
/// version (`If-Match: <current version>` required). Body: `kind`, `name`, `scope`
/// (`personal` or `org`; a team copy is made by sharing), `content`, and for `org` an optional
/// `mandatory`. The kind and scope of an item never change.
pub async fn put(
    auth: Authed,
    Path(id): Path<String>,
    headers: HeaderMap,
    ApiJson(body): ApiJson<Value>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = Who::of(&auth).await?;
    let id = item_id(&id)?;
    let expected = if_match(&headers)?;

    let obj = body
        .as_object()
        .ok_or_else(|| pointer("", "the body must be an object"))?;
    for k in obj.keys() {
        if !matches!(
            k.as_str(),
            "kind" | "name" | "scope" | "content" | "mandatory"
        ) {
            return Err(pointer(&format!("/{}", sanitise(k)), "unknown field").into());
        }
    }
    let required = |k: &str| -> CResult<&Value> {
        obj.get(k)
            .ok_or_else(|| pointer(&format!("/{k}"), "missing"))
    };
    let kind = required("kind")?
        .as_str()
        .and_then(Kind::parse)
        .ok_or_else(|| pointer("/kind", "must be settings, keys, theme or layout"))?;
    let scope = match required("scope")?.as_str().and_then(Scope::parse) {
        Some(Scope::Team(_)) => {
            return Err(pointer(
                "/scope",
                "team items are made with POST /v1/custom/items/{id}/share",
            )
            .into());
        }
        Some(s) => s,
        None => return Err(pointer("/scope", "must be personal or org").into()),
    };
    let mandatory = match obj.get("mandatory") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(pointer("/mandatory", "must be true or false").into()),
    };
    if scope == Scope::Org && !who.admin {
        return Err(CustomError::Forbidden.into());
    }
    if mandatory && scope != Scope::Org {
        return Err(pointer("/mandatory", "only organisation items can be mandatory").into());
    }
    let name = required("name")?
        .as_str()
        .ok_or_else(|| pointer("/name", "must be a string"))?
        .to_owned();
    schema::check_name(&name).map_err(CustomError::from)?;
    let content = required("content")?.clone();
    schema::validate(kind, &content).map_err(at_content)?;
    let sha = content_hash(&content);

    let created = write(
        &auth.rt,
        &auth.ctx(),
        &format!("customisation: put {}", scope.render()),
        |snap| {
            let existing = match snap.items.get(&id) {
                Some(e) if who.sees(e) => Some(e),
                Some(_) => return Err(CustomError::NotFound),
                None => None,
            };
            let version = match existing {
                None => {
                    if expected.is_some() {
                        return Err(CustomError::VersionMismatch { current: 0 });
                    }
                    1
                }
                Some(e) => {
                    if e.scope != scope || e.kind != kind {
                        return Err(CustomError::Conflict(
                            "scope_or_kind_changed",
                            "the kind and scope of an item cannot change",
                        ));
                    }
                    if !who.may_remove(e) {
                        return Err(CustomError::Forbidden);
                    }
                    match expected {
                        None => return Err(CustomError::IfMatchRequired),
                        Some(v) if v != e.version => {
                            return Err(CustomError::VersionMismatch { current: e.version });
                        }
                        Some(_) => e.version + 1,
                    }
                }
            };
            let item = Item {
                id,
                kind,
                name: name.clone(),
                scope,
                author: Some(who.person),
                version,
                content: content.clone(),
                content_sha256: sha.clone(),
                mandatory,
                updated_at: Utc::now(),
                source: None,
            };
            let mut plan = Plan::new((item.clone(), existing.is_none()));
            plan.put.push(item.to_node()?);
            if scope == Scope::Org {
                plan.audit
                    .push(("custom_org_put", audit_detail(&item, None)));
                if existing.is_none_or(|e| e.mandatory != mandatory) {
                    plan.audit.push((
                        "custom_mandatory_change",
                        audit_detail(&item, Some(mandatory)),
                    ));
                }
            }
            Ok(plan)
        },
    )
    .await?;
    let (item, created) = created;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(item_json(&item, true, None))))
}

/// Ids, version, hash and scope. Never the content or the name.
fn audit_detail(item: &Item, mandatory: Option<bool>) -> Value {
    let mut v = json!({
        "item": item.id,
        "kind": item.kind.as_str(),
        "scope": item.scope.render(),
        "version": item.version,
        "content_sha256": item.content_sha256,
    });
    if let (Some(m), Some(map)) = (mandatory, v.as_object_mut()) {
        map.insert("mandatory".to_owned(), json!(m));
    }
    if let (Some((src, ver)), Some(map)) = (item.source, v.as_object_mut()) {
        map.insert("source_item".to_owned(), json!(src));
        map.insert("source_version".to_owned(), json!(ver));
    }
    v
}

/// A key in a pointer: harmless characters only, bounded.
fn sanitise(key: &str) -> String {
    key.chars()
        .take(48)
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':') {
                c
            } else {
                '?'
            }
        })
        .collect()
}

/// `DELETE /v1/custom/items/{id}`: the author removes a personal item or their shared copy; a
/// team lead of that team or a tenant admin may remove a team copy; a tenant admin removes
/// an organisation item. Members' choices about a removed team item go with it.
pub async fn delete(auth: Authed, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let who = Who::of(&auth).await?;
    let id = item_id(&id)?;
    write(&auth.rt, &auth.ctx(), "customisation: delete", |snap| {
        let item = find(snap, &who, id)?;
        if !who.may_remove(item) {
            return Err(CustomError::Forbidden);
        }
        let mut plan = Plan::new(());
        plan.delete.push(NodeId::from_uuid(item.id));
        for (person, it) in &snap.enables {
            if *it == item.id {
                plan.delete.push(enable_id(*person, *it));
            }
        }
        match item.scope {
            Scope::Personal => {}
            Scope::Team(_) => plan
                .audit
                .push(("custom_team_remove", audit_detail(item, None))),
            Scope::Org => {
                plan.audit
                    .push(("custom_org_delete", audit_detail(item, None)));
                if item.mandatory {
                    plan.audit
                        .push(("custom_mandatory_change", audit_detail(item, Some(false))));
                }
            }
        }
        Ok(plan)
    })
    .await?;
    Ok(Json(json!({ "deleted": id })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShareBody {
    team: String,
}

/// `POST /v1/custom/items/{id}/share`: a team-scoped copy of the caller's personal item, pinned
/// to its current version. The caller must be its author and in the team. Sharing again (after
/// editing the personal item) moves the same copy to the new version; members' choices stay.
pub async fn share(
    auth: Authed,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<ShareBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = Who::of(&auth).await?;
    let id = item_id(&id)?;
    let team: TeamId = body
        .team
        .parse()
        .map_err(|_| pointer("/team", "must be a team id"))?;
    let (copy, created) = write(&auth.rt, &auth.ctx(), "customisation: share", |snap| {
        let source = find(snap, &who, id)?;
        // After the lookup, so someone else's item stays a 404 whatever team is named.
        if !who.teams.contains(&team) {
            return Err(CustomError::NotInTeam);
        }
        if source.scope != Scope::Personal {
            return Err(CustomError::Conflict(
                "not_personal",
                "only a personal item can be shared",
            ));
        }
        // The schema may have moved on since the item was saved: refuse to share what the app
        // would skip.
        schema::validate(source.kind, &source.content).map_err(at_content)?;
        let mut bytes = team.as_uuid().as_bytes().to_vec();
        bytes.extend_from_slice(source.id.as_bytes());
        let copy_id = Uuid::new_v5(&COPY_NS, &bytes);
        let previous = snap.items.get(&copy_id);
        let copy = Item {
            id: copy_id,
            kind: source.kind,
            name: source.name.clone(),
            scope: Scope::Team(team),
            author: Some(who.person),
            version: previous.map_or(1, |p| p.version + 1),
            content: source.content.clone(),
            content_sha256: source.content_sha256.clone(),
            mandatory: false,
            updated_at: Utc::now(),
            source: Some((source.id, source.version)),
        };
        let mut plan = Plan::new((copy.clone(), previous.is_none()));
        plan.put.push(copy.to_node()?);
        plan.audit.push(("custom_share", audit_detail(&copy, None)));
        Ok(plan)
    })
    .await?;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(item_json(&copy, true, Some(false)))))
}

async fn choose(auth: Authed, id: String, on: bool) -> ApiResult<Json<Value>> {
    let who = Who::of(&auth).await?;
    let id = item_id(&id)?;
    let enabled = write(&auth.rt, &auth.ctx(), "customisation: choose", |snap| {
        let item = find(snap, &who, id)?;
        match item.scope {
            // Organisation defaults are not a member's to switch; a mandatory one is on for
            // everyone, always.
            Scope::Org if item.mandatory => {
                if on {
                    return Ok(Plan::new(true));
                }
                return Err(CustomError::Mandatory);
            }
            Scope::Team(t) if who.teams.contains(&t) => {}
            Scope::Team(_) => return Err(CustomError::NotFound),
            _ => {
                return Err(CustomError::Conflict(
                    "not_team_item",
                    "only a team item can be turned on or off",
                ));
            }
        }
        let has = snap.enables.contains(&(who.person, item.id));
        let mut plan = Plan::new(on);
        match (on, has) {
            (true, false) => plan.put.push(enable_node(who.person, item.id)?),
            (false, true) => plan.delete.push(enable_id(who.person, item.id)),
            _ => {}
        }
        Ok(plan)
    })
    .await?;
    Ok(Json(json!({ "id": id, "enabled": enabled })))
}

/// `POST /v1/custom/items/{id}/enable`: the caller uses this team item (off until then).
pub async fn enable(auth: Authed, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    choose(auth, id, true).await
}

/// `POST /v1/custom/items/{id}/disable`: the caller stops using it. Mandatory items: 409.
pub async fn disable(auth: Authed, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    choose(auth, id, false).await
}

// ------------------------------------------------------------------ effective

/// Where a part of the effective customisation came from, highest first.
pub const ORDER: [&str; 5] = ["org_mandatory", "personal", "team", "org", "default"];

fn tier(item: &Item) -> usize {
    match item.scope {
        Scope::Org if item.mandatory => 0,
        Scope::Personal => 1,
        Scope::Team(_) => 2,
        Scope::Org => 3,
    }
}

fn from_json(item: &Item) -> Value {
    json!({
        "source": ORDER[tier(item)],
        "item": item.id,
        "name": item.name,
        "scope": item.scope.render(),
        "version": item.version,
    })
}

fn default_from() -> Value {
    json!({ "source": "default" })
}

/// Flattens a document to `(key, value)` pairs: a key for settings and keys, `group.token` for a
/// theme.
fn flatten(kind: Kind, content: &Value) -> Vec<(String, Value)> {
    let Some(obj) = content.as_object() else {
        return Vec::new();
    };
    match kind {
        Kind::Theme => obj
            .iter()
            .filter_map(|(g, tokens)| Some((g, tokens.as_object()?)))
            .flat_map(|(g, tokens)| {
                tokens
                    .iter()
                    .map(move |(t, v)| (format!("{g}.{t}"), v.clone()))
            })
            .collect(),
        _ => obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
    }
}

fn unflatten(kind: Kind, flat: &BTreeMap<String, Value>) -> Value {
    let mut out = Map::new();
    for (k, v) in flat {
        if kind == Kind::Theme {
            if let Some((group, token)) = k.split_once('.') {
                let g = out
                    .entry(group.to_owned())
                    .or_insert_with(|| Value::Object(Map::new()));
                if let Some(m) = g.as_object_mut() {
                    m.insert(token.to_owned(), v.clone());
                }
            }
        } else {
            out.insert(k.clone(), v.clone());
        }
    }
    Value::Object(out)
}

/// What applies to `who`, per kind, with the source of every part, and what was skipped.
fn effective_for(snap: &Snapshot, who: &Who) -> Value {
    let mut candidates: Vec<&Item> = snap
        .items
        .values()
        .filter(|i| match i.scope {
            Scope::Org => true,
            Scope::Personal => i.author == Some(who.person),
            Scope::Team(t) => who.teams.contains(&t) && snap.enables.contains(&(who.person, i.id)),
        })
        .collect();
    // Highest source first; inside one source the newest first (then by id, so it is total).
    candidates.sort_by(|a, b| {
        (tier(a), std::cmp::Reverse(a.updated_at), a.id).cmp(&(
            tier(b),
            std::cmp::Reverse(b.updated_at),
            b.id,
        ))
    });
    let mut skipped = Vec::new();
    let mut valid: Vec<&Item> = Vec::new();
    for item in candidates {
        match schema::validate(item.kind, &item.content) {
            Ok(()) => valid.push(item),
            Err(e) => skipped.push(json!({
                "id": item.id,
                "kind": item.kind.as_str(),
                "name": item.name,
                "scope": item.scope.render(),
                "version": item.version,
                "reason": e.reason,
                "path": format!("/content{}", e.path),
            })),
        }
    }

    let mut out = Map::new();
    for kind in Kind::ALL {
        let items: Vec<&Item> = valid.iter().copied().filter(|i| i.kind == kind).collect();
        let part = if kind.merges_by_key() {
            let mut values: BTreeMap<String, Value> = BTreeMap::new();
            let mut from: BTreeMap<String, Value> = BTreeMap::new();
            for item in &items {
                for (k, v) in flatten(kind, &item.content) {
                    from.entry(k.clone()).or_insert_with(|| {
                        values.insert(k, v);
                        from_json(item)
                    });
                }
            }
            let builtin = match kind {
                Kind::Settings => schema::builtin_settings(),
                Kind::Keys => schema::builtin_keys(),
                _ => Map::new(),
            };
            for (k, v) in builtin {
                from.entry(k.clone()).or_insert_with(|| {
                    values.insert(k, v);
                    default_from()
                });
            }
            json!({
                "rule": "merged by key: the highest source that sets a key wins that key",
                "value": unflatten(kind, &values),
                "from": from,
            })
        } else {
            match items.first() {
                Some(top) => json!({
                    "rule": "taken whole from the highest source that has one",
                    "value": top.content,
                    "from": from_json(top),
                }),
                None => json!({
                    "rule": "taken whole from the highest source that has one",
                    "value": Value::Null,
                    "from": default_from(),
                }),
            }
        };
        out.insert(kind.as_str().to_owned(), part);
    }
    out.insert("order".to_owned(), json!(ORDER));
    out.insert("skipped".to_owned(), Value::Array(skipped));
    Value::Object(out)
}

/// `GET /v1/custom/effective`: what applies to the caller. Order: mandatory organisation items,
/// then the caller's personal items, then team items they have turned on, then organisation
/// defaults, then the built-in default. Settings, keys and theme merge by key; a layout is
/// taken whole from the highest source. An item that no longer validates is left out and
/// listed under `skipped`; it never fails the request.
pub async fn effective(auth: Authed) -> ApiResult<Json<Value>> {
    let who = Who::of(&auth).await?;
    let snap = read(&auth.rt, &auth.ctx()).await?;
    Ok(Json(effective_for(&snap, &who)))
}

// ------------------------------------------------------------------ erasure

/// What erasing a person took out of customisation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ErasedCustomisation {
    /// Personal items deleted.
    pub personal_items: usize,
    /// Team and organisation items the person authored, kept with no author.
    pub unattributed: usize,
    /// The person's choices about team items, deleted.
    pub choices: usize,
    /// The erasure commit, carrying an `ErasureMark` (`None` when there was nothing to erase).
    /// The host's erase path puts it in the set the purge rewrites.
    pub commit: Option<CommitId>,
}

/// Erases a person's customisation: their personal items and their choices are deleted, and
/// items of theirs that others use (team copies, organisation items) stay but lose the author.
/// The caller's `ctx` is the erasing admin's and needs `Action::Erase`.
///
/// Everything is one commit with an `ErasureMark` (spec 0100), like the other erase parts. The
/// deleted nodes are what the purge removes from every older stored version (each becomes a
/// tombstone with no props, so the name and content are gone at every old commit); the kept
/// items are named as blanked, so every older version takes the props of the unattributed one
/// and no old version names the author. A kept item's older versions therefore show its
/// current content, not what it held then. The caller queues `Job::PurgeErased` and includes
/// [`ErasedCustomisation::commit`] in the erasure it reports.
pub async fn erase_person(
    rt: &TenantRuntime,
    ctx: &TenantCtx,
    person: PersonId,
) -> Result<ErasedCustomisation, CustomError> {
    guard(rt, ctx)?;
    let caller = rt.graph.view(ctx, &Ref::main()).await?;
    rt.graph
        .authorizer()
        .authorize(
            caller.principal(),
            Action::Erase,
            &Resource::of_type("Source"),
            (),
        )
        .map_err(|_| CustomError::Forbidden)?;
    let now = Utc::now();
    let (mut counts, commit) = write_with_commit(rt, ctx, "erase person's customisation", |snap| {
        let mut counts = ErasedCustomisation::default();
        let mut plan = Plan::new(ErasedCustomisation::default());
        let mut blanked: Vec<NodeId> = Vec::new();
        for item in snap.items.values().filter(|i| i.author == Some(person)) {
            if item.scope == Scope::Personal {
                counts.personal_items += 1;
                plan.delete.push(NodeId::from_uuid(item.id));
            } else {
                counts.unattributed += 1;
                let mut kept = item.clone();
                kept.author = None;
                blanked.push(NodeId::from_uuid(item.id));
                plan.put.push(kept.to_node()?);
            }
        }
        for (p, item) in &snap.enables {
            if *p == person {
                counts.choices += 1;
                plan.delete.push(enable_id(*p, *item));
            }
        }
        if !plan.put.is_empty() || !plan.delete.is_empty() {
            plan.put
                .push(ErasureMark::text(person, blanked, now.timestamp_millis()).to_node()?);
        }
        plan.out = counts;
        Ok(plan)
    })
    .await?;
    counts.commit = commit;
    Ok(counts)
}

pub(crate) fn routes() -> axum::Router<crate::ApiState> {
    use axum::routing::{get as get_, post};
    axum::Router::new()
        .route("/v1/custom/effective", get_(effective))
        .route("/v1/custom/items", get_(list))
        .route("/v1/custom/items/{id}", get_(get).put(put).delete(delete))
        .route("/v1/custom/items/{id}/share", post(share))
        .route("/v1/custom/items/{id}/enable", post(enable))
        .route("/v1/custom/items/{id}/disable", post(disable))
}
