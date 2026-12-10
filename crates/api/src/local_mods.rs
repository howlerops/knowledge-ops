//! The tenant switch for local code mods (spec 0119, ADR 0015 "Decisions on local code mods", 2).
//!
//! **This is a policy the client obeys, not enforcement.** The server stores the setting and
//! tells the client; a modified or old client can ignore it, and nothing on any other route
//! changes because of it. The UI says so too.
//!
//! - `GET /v1/admin/local-mods` (any signed-in member of the tenant): `{"local_mods":
//!   "allowed"|"off", ...}`. The value is also in `GET /v1/me` as `local_mods`.
//! - `PUT /v1/admin/local-mods` (tenant admin, `Action::Admin`): body `{"local_mods": ...}`,
//!   answers like the GET. A change writes the setting and an `AuditEntry` (who, old, new) in one
//!   commit, retried on a lost head race with `audit::commit_retrying`. Setting the value it
//!   already has writes nothing.
//! - `POST /v1/me/local-mods/loaded` (any member): a client reports a mod it has loaded: `name`,
//!   `version`, `capabilities` (no code, no paths; unknown fields are refused). `off` answers
//!   `403 local_mods_off` and writes an audit entry (who only); `allowed` stores the report as an
//!   audit entry (201). Malformed or oversized reports are 400 and store nothing.
//! - `GET /v1/admin/local-mods/loaded` (admin): the reports of this tenant, grouped by person,
//!   name, version and capabilities, newest first.
//!
//! Limits: `name` 1-64 chars (letters, digits, space, `.-_`), `version` 1-32 chars (letters,
//! digits, `.-_+`), at most 32 capabilities, each 1-64 chars (letters, digits, `.-_:`), no
//! duplicates. The listing returns at most [`MAX_LISTED`] groups.
//!
//! Storage: a `LocalModsSetting` node (fixed id) in the tenant's graph on `main`, label
//! `internal`, read and written as the system principal with the caller as the commit's actor.
//! Every function takes the caller's `TenantCtx` and reaches only that tenant's graph.

use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::http::StatusCode;
use chrono::{SecondsFormat, Utc};
use ko_kernel::{Actor, BranchName, Cause, Label, LabelSet, Node, NodeId, TenantCtx, TypeName};
use ko_store::Ref;
use ko_worker::TenantRuntime;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::audit::{self, AUDIT_TYPE};
use crate::auth::{ApiJson, Authed};
use crate::error::ApiError;
use crate::skills::require_admin;

type ApiResult<T> = Result<T, ApiError>;

/// Node type of the stored setting.
pub const SETTING_TYPE: &str = "LocalModsSetting";
const SETTING_ID: Uuid = Uuid::from_u128(0x6b6f_2d6c_6f63_616c_2d6d_6f64_0000_0001);

const ACTION_SET: &str = "local_mods.set";
const ACTION_LOADED: &str = "local_mods.loaded";
const ACTION_REFUSED: &str = "local_mods.load_refused";

pub const MAX_NAME_CHARS: usize = 64;
pub const MAX_VERSION_CHARS: usize = 32;
pub const MAX_CAPABILITIES: usize = 32;
pub const MAX_CAPABILITY_CHARS: usize = 64;
/// Most groups one listing returns.
pub const MAX_LISTED: usize = 500;

/// What the client is told to do about local code mods.
const NOTE: &str = "This is a policy the client obeys, not a technical guarantee: a modified or \
                    older client can ignore it, and the server enforces nothing because of it.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LocalMods {
    Allowed,
    Off,
}

impl LocalMods {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            LocalMods::Allowed => "allowed",
            LocalMods::Off => "off",
        }
    }
}

/// The system context of `rt`, once `ctx` is known to be a context of the same tenant.
fn guard(rt: &TenantRuntime, ctx: &TenantCtx) -> ApiResult<TenantCtx> {
    if ctx.tenant() != rt.tenant.id {
        return Err(ApiError::not_found());
    }
    Ok(rt.system_ctx())
}

fn parse_value(node: &Node) -> LocalMods {
    match node.props.get("value").and_then(Value::as_str) {
        Some("allowed") => LocalMods::Allowed,
        Some("off") => LocalMods::Off,
        // Unreadable: the restrictive reading.
        _ => {
            tracing::warn!("local mods setting is unreadable; treating it as off");
            LocalMods::Off
        }
    }
}

/// The tenant's setting (default `allowed`) with who changed it last and when.
pub(crate) async fn read(
    rt: &TenantRuntime,
    ctx: &TenantCtx,
) -> ApiResult<(LocalMods, Option<Value>, Option<Value>)> {
    let sys = guard(rt, ctx)?;
    let view = rt.graph.view(&sys, &Ref::main()).await?;
    let nodes = view.nodes_of_type(&TypeName::new(SETTING_TYPE)).await?;
    Ok(match nodes.into_iter().next().map(|n| n.into_inner()) {
        Some(node) => (
            parse_value(&node),
            node.props.get("updated_by").cloned(),
            node.props.get("updated_at").cloned(),
        ),
        None => (LocalMods::Allowed, None, None),
    })
}

fn shape(v: LocalMods, by: Option<Value>, at: Option<Value>) -> Value {
    json!({
        "local_mods": v.as_str(),
        "updated_by": by,
        "updated_at": at,
        "enforcement": "client_policy",
        "note": NOTE,
    })
}

/// `GET /v1/admin/local-mods`: any signed-in member. A policy the client obeys.
pub async fn get(auth: Authed) -> ApiResult<Json<Value>> {
    let (v, by, at) = read(&auth.rt, &auth.ctx()).await?;
    Ok(Json(shape(v, by, at)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutBody {
    local_mods: LocalMods,
}

/// `PUT /v1/admin/local-mods`: tenant admin only. A change and its audit entry (who, old, new)
/// are one commit. A policy the client obeys, not enforcement.
pub async fn put(auth: Authed, ApiJson(body): ApiJson<PutBody>) -> ApiResult<Json<Value>> {
    require_admin(&auth).await?;
    let ctx = auth.ctx();
    let sys = guard(&auth.rt, &ctx)?;
    let by = auth.identity.person;
    let actor = Actor::Person(by);
    let new = body.local_mods;
    let label = Label::new("internal").map_err(|e| {
        tracing::error!(error = %e, "local mods label");
        ApiError::internal()
    })?;
    let at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    audit::commit_retrying("local mods setting", || async {
        // Each try reads the current head and pins the write to it, so the old value in the
        // audit entry is the value this commit replaces.
        let view = auth.rt.graph.view(&sys, &Ref::main()).await?;
        let mut current = LocalMods::Allowed;
        for n in view.nodes_of_type(&TypeName::new(SETTING_TYPE)).await? {
            current = parse_value(&n.into_inner());
        }
        if current == new {
            return Ok(());
        }
        let mut tx = auth
            .rt
            .graph
            .tx_on_behalf_at(&sys, &BranchName::main(), actor.clone(), view.commit())
            .await?;
        let mut props = BTreeMap::new();
        props.insert("value".to_owned(), json!(new.as_str()));
        props.insert("updated_by".to_owned(), json!(by));
        props.insert("updated_at".to_owned(), json!(at));
        tx.put_node(Node {
            id: NodeId::from_uuid(SETTING_ID),
            ty: TypeName::new(SETTING_TYPE),
            props,
            labels: LabelSet::from_labels([label.clone()]),
            scopes: BTreeSet::new(),
        })?;
        let detail = json!({ "old": current.as_str(), "new": new.as_str(), "at": at });
        let entry = {
            let mut props = BTreeMap::new();
            props.insert("action".to_owned(), json!(ACTION_SET));
            props.insert("by".to_owned(), json!(by));
            props.insert("detail".to_owned(), detail);
            Node {
                id: NodeId::new(),
                ty: TypeName::new(AUDIT_TYPE),
                props,
                labels: LabelSet::from_labels([label.clone()]),
                scopes: BTreeSet::new(),
            }
        };
        tx.put_node(entry)?;
        let message = format!(
            "audit: {ACTION_SET} old={} new={}",
            current.as_str(),
            new.as_str()
        );
        tx.commit_at(Cause::Human, &message, Vec::new(), Utc::now())
            .await?;
        Ok(())
    })
    .await?;
    let (v, by, at) = read(&auth.rt, &ctx).await?;
    Ok(Json(shape(v, by, at)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoadedBody {
    name: String,
    version: String,
    capabilities: Vec<String>,
}

fn invalid(what: &str) -> ApiError {
    ApiError::bad_request(format!("the load report is not valid: {what}"))
}

fn check_text(s: &str, max: usize, extra: &[char], what: &str) -> ApiResult<()> {
    let n = s.chars().count();
    if n == 0 || n > max {
        return Err(invalid(&format!("{what} must be 1 to {max} characters")));
    }
    if !s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || extra.contains(&c))
    {
        return Err(invalid(&format!(
            "{what} has a character that is not allowed"
        )));
    }
    Ok(())
}

fn validate(b: &LoadedBody) -> ApiResult<()> {
    check_text(&b.name, MAX_NAME_CHARS, &[' ', '.', '-', '_'], "name")?;
    if b.name.trim() != b.name {
        return Err(invalid("name must not start or end with a space"));
    }
    check_text(
        &b.version,
        MAX_VERSION_CHARS,
        &['.', '-', '_', '+'],
        "version",
    )?;
    if b.capabilities.len() > MAX_CAPABILITIES {
        return Err(invalid(&format!("at most {MAX_CAPABILITIES} capabilities")));
    }
    let mut seen = BTreeSet::new();
    for c in &b.capabilities {
        check_text(
            c,
            MAX_CAPABILITY_CHARS,
            &['.', '-', '_', ':'],
            "a capability",
        )?;
        if !seen.insert(c.as_str()) {
            return Err(invalid("a capability is listed twice"));
        }
    }
    Ok(())
}

/// `POST /v1/me/local-mods/loaded`: a client reports a mod it has loaded. While the setting is
/// `off`: `403 local_mods_off`, audited. While `allowed`: stored as an audit entry.
pub async fn loaded(
    auth: Authed,
    ApiJson(body): ApiJson<LoadedBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let (setting, _, _) = read(&auth.rt, &auth.ctx()).await?;
    if setting == LocalMods::Off {
        // Only who is recorded: the refused report's text is never stored.
        audit::record(&auth, ACTION_REFUSED, json!({})).await?;
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "local_mods_off",
            "local code mods are turned off for this organisation",
        ));
    }
    validate(&body)?;
    let mut caps = body.capabilities;
    caps.sort();
    audit::record(
        &auth,
        ACTION_LOADED,
        json!({
            "name": body.name,
            "version": body.version,
            "capabilities": caps,
            "at": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        }),
    )
    .await?;
    Ok((StatusCode::CREATED, Json(json!({ "recorded": true }))))
}

/// (person, name, version, capabilities)
type GroupKey = (String, String, String, Vec<String>);

/// `GET /v1/admin/local-mods/loaded`: admin only, this tenant's reports grouped by person, name,
/// version and capabilities, newest first.
pub async fn list_loaded(auth: Authed) -> ApiResult<Json<Value>> {
    require_admin(&auth).await?;
    let sys = guard(&auth.rt, &auth.ctx())?;
    let view = auth.rt.graph.view(&sys, &Ref::main()).await?;
    // (person, name, version, capabilities) -> (last reported, count)
    let mut groups: BTreeMap<GroupKey, (String, u64)> = BTreeMap::new();
    for n in view.nodes_of_type(&TypeName::new(AUDIT_TYPE)).await? {
        let node = n.into_inner();
        if node.props.get("action").and_then(Value::as_str) != Some(ACTION_LOADED) {
            continue;
        }
        let (Some(by), Some(d)) = (node.props.get("by"), node.props.get("detail")) else {
            continue;
        };
        let text = |k: &str| d.get(k).and_then(Value::as_str).map(str::to_owned);
        let (Some(name), Some(version), Some(at)) = (text("name"), text("version"), text("at"))
        else {
            continue;
        };
        let caps: Vec<String> = d
            .get("capabilities")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let entry = groups
            .entry((
                by.as_str().map_or_else(|| by.to_string(), str::to_owned),
                name,
                version,
                caps,
            ))
            .or_insert((at.clone(), 0));
        entry.1 += 1;
        if at > entry.0 {
            entry.0 = at;
        }
    }
    let mut rows: Vec<_> = groups.into_iter().collect();
    rows.sort_by(|a, b| b.1.0.cmp(&a.1.0).then_with(|| a.0.cmp(&b.0)));
    let truncated = rows.len() > MAX_LISTED;
    rows.truncate(MAX_LISTED);
    let reports: Vec<Value> = rows
        .into_iter()
        .map(|((person, name, version, caps), (last, count))| {
            json!({
                "person": person,
                "name": name,
                "version": version,
                "capabilities": caps,
                "last_reported_at": last,
                "reports": count,
            })
        })
        .collect();
    Ok(Json(json!({
        "loaded": reports,
        "truncated": truncated,
        "enforcement": "client_policy",
        "note": NOTE,
    })))
}
