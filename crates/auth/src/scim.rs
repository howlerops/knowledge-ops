//! SCIM 2.0 (RFC 7643, 7644) Users and Groups over [`Directory`].
//!
//! The logic is here; the HTTP shell (bearer token, routes, content type) is in `ko-api`,
//! which also fixes the tenant: every method takes the tenant the token belongs to and the
//! directory never looks outside it. Deactivating or deleting a user ends their sessions.
//! Groups grant roles (a group named like a role) or teams (any other name).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use ko_kernel::{PersonId, TenantId};
use serde_json::{Map, Value, json};

use crate::directory::{
    DirGroup, DirUser, Directory, DirectoryError, NewUser, UserUpdate, normalize_email,
};
use crate::session::SessionStore;

const USER_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:User";
const GROUP_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:Group";
const LIST_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:ListResponse";
const ERROR_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:Error";
const MAX_PAGE: usize = 100;
const MAX_NAME: usize = 256;

#[derive(Debug, Clone)]
pub struct ScimConfig {
    /// URL path prefix of the endpoints, for `meta.location` (`/scim/v2`).
    pub base: String,
    /// Group names that grant a role rather than a team (compared case-insensitively).
    pub role_names: Vec<String>,
}

impl Default for ScimConfig {
    fn default() -> Self {
        Self {
            base: "/scim/v2".to_owned(),
            role_names: vec!["member".to_owned(), "lead".to_owned(), "admin".to_owned()],
        }
    }
}

/// A successful answer: status, optional body, optional `Location`.
#[derive(Debug, Clone, PartialEq)]
pub struct ScimReply {
    pub status: u16,
    pub body: Option<Value>,
    pub location: Option<String>,
}

/// A SCIM error response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScimError {
    pub status: u16,
    pub scim_type: Option<&'static str>,
    pub detail: String,
}

impl ScimError {
    fn new(status: u16, scim_type: Option<&'static str>, detail: &str) -> Self {
        Self {
            status,
            scim_type,
            detail: detail.to_owned(),
        }
    }

    pub fn body(&self) -> Value {
        let mut body = json!({
            "schemas": [ERROR_SCHEMA],
            "status": self.status.to_string(),
            "detail": self.detail,
        });
        if let (Some(t), Some(map)) = (self.scim_type, body.as_object_mut()) {
            map.insert("scimType".to_owned(), json!(t));
        }
        body
    }

    pub fn not_found() -> Self {
        Self::new(404, None, "resource not found")
    }

    pub fn unauthorized() -> Self {
        Self::new(401, None, "invalid or missing bearer token")
    }

    pub fn invalid_syntax(detail: &str) -> Self {
        Self::new(400, Some("invalidSyntax"), detail)
    }
}

impl From<DirectoryError> for ScimError {
    fn from(e: DirectoryError) -> Self {
        match e {
            DirectoryError::NotFound => Self::not_found(),
            DirectoryError::Conflict => Self::new(409, Some("uniqueness"), "already exists"),
            DirectoryError::Backend(cause) => {
                tracing::error!(error = %cause, "scim directory failure");
                Self::new(500, None, "internal error")
            }
        }
    }
}

type Result<T> = std::result::Result<T, ScimError>;

pub struct Scim {
    directory: Arc<dyn Directory>,
    sessions: Arc<dyn SessionStore>,
    config: ScimConfig,
}

fn parse_person(id: &str) -> Result<PersonId> {
    id.parse().map_err(|_| ScimError::not_found())
}

fn truthy(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        Value::String(s) if s.eq_ignore_ascii_case("true") => Some(true),
        Value::String(s) if s.eq_ignore_ascii_case("false") => Some(false),
        _ => None,
    }
}

fn text<'a>(body: &'a Value, key: &str) -> Option<&'a str> {
    body.get(key).and_then(Value::as_str)
}

fn clean_name(raw: &str) -> Result<String> {
    let name = raw.trim();
    if name.is_empty() || name.len() > MAX_NAME || name.chars().any(char::is_control) {
        return Err(ScimError::new(
            400,
            Some("invalidValue"),
            "the name is not valid",
        ));
    }
    Ok(name.to_owned())
}

/// `displayName`, else `name.formatted`, else given and family names.
fn display_name_of(body: &Value) -> Option<String> {
    if let Some(d) = text(body, "displayName").filter(|d| !d.trim().is_empty()) {
        return Some(d.to_owned());
    }
    let name = body.get("name")?;
    if let Some(f) = text(name, "formatted").filter(|f| !f.trim().is_empty()) {
        return Some(f.to_owned());
    }
    let parts: Vec<&str> = ["givenName", "familyName"]
        .iter()
        .filter_map(|k| text(name, k))
        .filter(|p| !p.trim().is_empty())
        .collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// A filter of the form `attr eq "value"`; the attribute is lower-cased.
fn parse_filter(filter: &str) -> Result<(String, String)> {
    let bad = || {
        ScimError::new(
            400,
            Some("invalidFilter"),
            "only `<attribute> eq \"<value>\"` is supported",
        )
    };
    let filter = filter.trim();
    let (attr, rest) = filter.split_once(' ').ok_or_else(bad)?;
    let rest = rest.trim_start();
    let (op, value) = rest.split_once(' ').ok_or_else(bad)?;
    let value = value.trim();
    if !op.eq_ignore_ascii_case("eq")
        || value.len() < 2
        || !value.starts_with('"')
        || !value.ends_with('"')
    {
        return Err(bad());
    }
    let inner = &value[1..value.len() - 1];
    if inner.contains('"') {
        return Err(bad());
    }
    Ok((attr.to_ascii_lowercase(), inner.to_owned()))
}

fn page<T>(items: Vec<T>, start: Option<usize>, count: Option<usize>) -> (Vec<T>, usize, usize) {
    let total = items.len();
    let start = start.unwrap_or(1).max(1);
    let count = count.unwrap_or(MAX_PAGE).min(MAX_PAGE);
    let slice: Vec<T> = items.into_iter().skip(start - 1).take(count).collect();
    (slice, total, start)
}

/// The operations of a PATCH body.
/// One PATCH operation: `op`, `path`, `value`.
type PatchOp = (String, Option<String>, Option<Value>);

fn operations(body: &Value) -> Result<Vec<PatchOp>> {
    let ops = body
        .get("Operations")
        .or_else(|| body.get("operations"))
        .and_then(Value::as_array)
        .ok_or_else(|| ScimError::invalid_syntax("Operations is required"))?;
    ops.iter()
        .map(|op| {
            let kind = text(op, "op")
                .map(str::to_ascii_lowercase)
                .filter(|k| matches!(k.as_str(), "add" | "replace" | "remove"))
                .ok_or_else(|| ScimError::new(400, Some("invalidSyntax"), "unknown operation"))?;
            Ok((
                kind,
                text(op, "path").map(str::to_owned),
                op.get("value").cloned(),
            ))
        })
        .collect()
}

impl Scim {
    pub fn new(
        directory: Arc<dyn Directory>,
        sessions: Arc<dyn SessionStore>,
        config: ScimConfig,
    ) -> Self {
        Self {
            directory,
            sessions,
            config,
        }
    }

    pub fn service_provider_config(&self) -> Value {
        json!({
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ServiceProviderConfig"],
            "patch": {"supported": true},
            "bulk": {"supported": false, "maxOperations": 0, "maxPayloadSize": 0},
            "filter": {"supported": true, "maxResults": MAX_PAGE},
            "changePassword": {"supported": false},
            "sort": {"supported": false},
            "etag": {"supported": false},
            "authenticationSchemes": [{
                "type": "oauthbearertoken",
                "name": "Bearer token",
                "description": "A per-workspace token set by a workspace admin",
                "primary": true
            }],
            "meta": {"resourceType": "ServiceProviderConfig", "location": format!("{}/ServiceProviderConfig", self.config.base)}
        })
    }

    fn location(&self, kind: &str, id: &str) -> String {
        format!("{}/{kind}/{id}", self.config.base)
    }

    fn user_json(&self, user: &DirUser, groups: &[DirGroup]) -> Value {
        let memberships: Vec<Value> = groups
            .iter()
            .filter(|g| g.members.contains(&user.id))
            .map(|g| json!({"value": g.id, "display": g.display_name, "$ref": self.location("Groups", &g.id)}))
            .collect();
        let id = user.id.to_string();
        let mut out = json!({
            "schemas": [USER_SCHEMA],
            "id": id,
            "userName": user.user_name,
            "displayName": user.display_name,
            "name": {"formatted": user.display_name},
            "emails": [{"value": user.user_name, "type": "work", "primary": true}],
            "active": user.active,
            "groups": memberships,
            "meta": {"resourceType": "User", "location": self.location("Users", &id)},
        });
        if let (Some(ext), Some(map)) = (&user.external_id, out.as_object_mut()) {
            map.insert("externalId".to_owned(), json!(ext));
        }
        out
    }

    fn group_json(&self, group: &DirGroup, users: &BTreeMap<PersonId, DirUser>) -> Value {
        let members: Vec<Value> = group
            .members
            .iter()
            .filter_map(|m| users.get(m))
            .map(|u| {
                let id = u.id.to_string();
                json!({"value": id, "display": u.display_name, "$ref": self.location("Users", &id)})
            })
            .collect();
        let mut out = json!({
            "schemas": [GROUP_SCHEMA],
            "id": group.id,
            "displayName": group.display_name,
            "members": members,
            "meta": {"resourceType": "Group", "location": self.location("Groups", &group.id)},
        });
        if let (Some(ext), Some(map)) = (&group.external_id, out.as_object_mut()) {
            map.insert("externalId".to_owned(), json!(ext));
        }
        out
    }

    async fn users_by_id(&self, t: TenantId) -> Result<BTreeMap<PersonId, DirUser>> {
        Ok(self
            .directory
            .list_users(t)
            .await?
            .into_iter()
            .map(|u| (u.id, u))
            .collect())
    }

    async fn deactivated(&self, person: PersonId) {
        if self.sessions.revoke_all_for(person).await.is_err() {
            tracing::error!("could not revoke the sessions of a deactivated person");
        }
    }

    /// Roles and teams every listed person gets from the groups they are now in.
    async fn recompute(&self, t: TenantId, people: BTreeSet<PersonId>) -> Result<()> {
        let groups = self.directory.list_groups(t).await?;
        let live = self.users_by_id(t).await?;
        for person in people {
            if !live.contains_key(&person) {
                continue;
            }
            let mut roles = BTreeSet::new();
            let mut teams = BTreeSet::new();
            for g in groups.iter().filter(|g| g.members.contains(&person)) {
                let lower = g.display_name.to_ascii_lowercase();
                if self
                    .config
                    .role_names
                    .iter()
                    .any(|r| r.eq_ignore_ascii_case(&lower))
                {
                    roles.insert(lower);
                } else {
                    teams.insert(g.display_name.clone());
                }
            }
            self.directory
                .set_memberships(t, person, &roles, &teams)
                .await?;
        }
        Ok(())
    }

    // ---- Users ----

    pub async fn create_user(&self, t: TenantId, body: &Value) -> Result<ScimReply> {
        let user_name =
            normalize_email(text(body, "userName").ok_or_else(|| {
                ScimError::new(400, Some("invalidValue"), "userName is required")
            })?);
        valid_user_name(&user_name)?;
        let display_name = match display_name_of(body) {
            Some(d) => clean_name(&d)?,
            None => user_name.split('@').next().unwrap_or(&user_name).to_owned(),
        };
        let active = match body.get("active") {
            None => true,
            Some(v) => truthy(v).ok_or_else(|| {
                ScimError::new(400, Some("invalidValue"), "active must be a boolean")
            })?,
        };
        if self.directory.find_user(t, &user_name).await?.is_some() {
            return Err(ScimError::new(
                409,
                Some("uniqueness"),
                "userName is already in use",
            ));
        }
        let user = self
            .directory
            .create_user(
                t,
                NewUser {
                    user_name,
                    display_name,
                    external_id: text(body, "externalId").map(str::to_owned),
                    active,
                },
            )
            .await?;
        let location = self.location("Users", &user.id.to_string());
        Ok(ScimReply {
            status: 201,
            body: Some(self.user_json(&user, &[])),
            location: Some(location),
        })
    }

    pub async fn get_user(&self, t: TenantId, id: &str) -> Result<ScimReply> {
        let user = self
            .directory
            .get_user(t, parse_person(id)?)
            .await?
            .ok_or_else(ScimError::not_found)?;
        let groups = self.directory.list_groups(t).await?;
        Ok(ok(self.user_json(&user, &groups)))
    }

    pub async fn list_users(
        &self,
        t: TenantId,
        filter: Option<&str>,
        start_index: Option<usize>,
        count: Option<usize>,
    ) -> Result<ScimReply> {
        let mut users = self.directory.list_users(t).await?;
        if let Some(f) = filter {
            let (attr, value) = parse_filter(f)?;
            match attr.as_str() {
                "username" => {
                    let want = normalize_email(&value);
                    users.retain(|u| u.user_name == want);
                }
                "externalid" => users.retain(|u| u.external_id.as_deref() == Some(value.as_str())),
                _ => {
                    return Err(ScimError::new(
                        400,
                        Some("invalidFilter"),
                        "filter on userName or externalId",
                    ));
                }
            }
        }
        let groups = self.directory.list_groups(t).await?;
        let (slice, total, start) = page(users, start_index, count);
        let resources: Vec<Value> = slice.iter().map(|u| self.user_json(u, &groups)).collect();
        Ok(ok(list_body(resources, total, start)))
    }

    pub async fn replace_user(&self, t: TenantId, id: &str, body: &Value) -> Result<ScimReply> {
        let person = parse_person(id)?;
        let current = self
            .directory
            .get_user(t, person)
            .await?
            .ok_or_else(ScimError::not_found)?;
        if let Some(name) = text(body, "userName")
            && normalize_email(name) != current.user_name
        {
            return Err(ScimError::new(
                400,
                Some("mutability"),
                "userName cannot be changed",
            ));
        }
        let mut update = UserUpdate::default();
        if let Some(d) = display_name_of(body) {
            update.display_name = Some(clean_name(&d)?);
        }
        update.external_id = Some(text(body, "externalId").map(str::to_owned));
        if let Some(v) = body.get("active") {
            update.active = Some(truthy(v).ok_or_else(|| {
                ScimError::new(400, Some("invalidValue"), "active must be a boolean")
            })?);
        }
        self.apply_user_update(t, person, &current, update).await
    }

    pub async fn patch_user(&self, t: TenantId, id: &str, body: &Value) -> Result<ScimReply> {
        let person = parse_person(id)?;
        let current = self
            .directory
            .get_user(t, person)
            .await?
            .ok_or_else(ScimError::not_found)?;
        let mut update = UserUpdate::default();
        for (op, path, value) in operations(body)? {
            let mut set = |key: &str, v: Option<&Value>| -> Result<()> {
                match key.to_ascii_lowercase().as_str() {
                    "active" => {
                        if op != "remove" {
                            update.active = Some(v.and_then(truthy).ok_or_else(|| {
                                ScimError::new(
                                    400,
                                    Some("invalidValue"),
                                    "active must be a boolean",
                                )
                            })?);
                        }
                    }
                    "displayname" | "name.formatted" => {
                        if op != "remove" {
                            let name = v.and_then(Value::as_str).ok_or_else(|| {
                                ScimError::new(400, Some("invalidValue"), "a name must be text")
                            })?;
                            update.display_name = Some(clean_name(name)?);
                        }
                    }
                    "externalid" => {
                        update.external_id = Some(if op == "remove" {
                            None
                        } else {
                            v.and_then(Value::as_str).map(str::to_owned)
                        });
                    }
                    "username" => {
                        if let Some(name) = v.and_then(Value::as_str)
                            && normalize_email(name) != current.user_name
                        {
                            return Err(ScimError::new(
                                400,
                                Some("mutability"),
                                "userName cannot be changed",
                            ));
                        }
                    }
                    // Attributes this directory does not keep are accepted and ignored.
                    _ => {}
                }
                Ok(())
            };
            match (path, value) {
                (Some(p), v) => set(&p, v.as_ref())?,
                (None, Some(Value::Object(map))) => {
                    for (k, v) in &map {
                        if k == "name" {
                            if let Some(f) = v.get("formatted") {
                                set("displayName", Some(f))?;
                            }
                        } else {
                            set(k, Some(v))?;
                        }
                    }
                }
                (None, _) => {
                    return Err(ScimError::invalid_syntax(
                        "an operation needs a path or an object value",
                    ));
                }
            }
        }
        self.apply_user_update(t, person, &current, update).await
    }

    async fn apply_user_update(
        &self,
        t: TenantId,
        person: PersonId,
        current: &DirUser,
        update: UserUpdate,
    ) -> Result<ScimReply> {
        let deactivating = update.active == Some(false) && current.active;
        let user = self.directory.update_user(t, person, update).await?;
        if deactivating || !user.active {
            self.deactivated(person).await;
        }
        let groups = self.directory.list_groups(t).await?;
        Ok(ok(self.user_json(&user, &groups)))
    }

    pub async fn delete_user(&self, t: TenantId, id: &str) -> Result<ScimReply> {
        let person = parse_person(id)?;
        self.directory
            .get_user(t, person)
            .await?
            .ok_or_else(ScimError::not_found)?;
        self.directory.delete_user(t, person).await?;
        self.deactivated(person).await;
        for mut g in self.directory.list_groups(t).await? {
            if g.members.contains(&person) {
                g.members.retain(|m| *m != person);
                self.directory.put_group(t, g).await?;
            }
        }
        self.directory
            .set_memberships(t, person, &BTreeSet::new(), &BTreeSet::new())
            .await?;
        Ok(ScimReply {
            status: 204,
            body: None,
            location: None,
        })
    }

    // ---- Groups ----

    async fn members_of(&self, t: TenantId, body: &Value) -> Result<Vec<PersonId>> {
        let Some(list) = body.get("members") else {
            return Ok(Vec::new());
        };
        let list = list
            .as_array()
            .ok_or_else(|| ScimError::new(400, Some("invalidValue"), "members must be a list"))?;
        let mut out = Vec::new();
        for m in list {
            out.push(self.member(t, m).await?);
        }
        Ok(out)
    }

    /// A member reference, checked against this tenant's people.
    async fn member(&self, t: TenantId, m: &Value) -> Result<PersonId> {
        let bad = || {
            ScimError::new(
                400,
                Some("invalidValue"),
                "a member is not a user of this workspace",
            )
        };
        let id: PersonId = text(m, "value")
            .ok_or_else(bad)?
            .parse()
            .map_err(|_| bad())?;
        self.directory.get_user(t, id).await?.ok_or_else(bad)?;
        Ok(id)
    }

    async fn name_taken(&self, t: TenantId, name: &str, except: Option<&str>) -> Result<bool> {
        Ok(self
            .directory
            .list_groups(t)
            .await?
            .iter()
            .any(|g| g.display_name.eq_ignore_ascii_case(name) && Some(g.id.as_str()) != except))
    }

    pub async fn create_group(&self, t: TenantId, body: &Value) -> Result<ScimReply> {
        let name = clean_name(text(body, "displayName").ok_or_else(|| {
            ScimError::new(400, Some("invalidValue"), "displayName is required")
        })?)?;
        if self.name_taken(t, &name, None).await? {
            return Err(ScimError::new(
                409,
                Some("uniqueness"),
                "displayName is already in use",
            ));
        }
        let mut members = self.members_of(t, body).await?;
        members.sort();
        members.dedup();
        let group = DirGroup {
            id: uuid::Uuid::new_v4().to_string(),
            display_name: name,
            external_id: text(body, "externalId").map(str::to_owned),
            members,
        };
        self.directory.put_group(t, group.clone()).await?;
        self.recompute(t, group.members.iter().copied().collect())
            .await?;
        let users = self.users_by_id(t).await?;
        Ok(ScimReply {
            status: 201,
            location: Some(self.location("Groups", &group.id)),
            body: Some(self.group_json(&group, &users)),
        })
    }

    pub async fn get_group(&self, t: TenantId, id: &str) -> Result<ScimReply> {
        let group = self
            .directory
            .get_group(t, id)
            .await?
            .ok_or_else(ScimError::not_found)?;
        let users = self.users_by_id(t).await?;
        Ok(ok(self.group_json(&group, &users)))
    }

    pub async fn list_groups(
        &self,
        t: TenantId,
        filter: Option<&str>,
        start_index: Option<usize>,
        count: Option<usize>,
    ) -> Result<ScimReply> {
        let mut groups = self.directory.list_groups(t).await?;
        if let Some(f) = filter {
            let (attr, value) = parse_filter(f)?;
            match attr.as_str() {
                "displayname" => groups.retain(|g| g.display_name.eq_ignore_ascii_case(&value)),
                "externalid" => groups.retain(|g| g.external_id.as_deref() == Some(value.as_str())),
                _ => {
                    return Err(ScimError::new(
                        400,
                        Some("invalidFilter"),
                        "filter on displayName or externalId",
                    ));
                }
            }
        }
        let users = self.users_by_id(t).await?;
        let (slice, total, start) = page(groups, start_index, count);
        let resources: Vec<Value> = slice.iter().map(|g| self.group_json(g, &users)).collect();
        Ok(ok(list_body(resources, total, start)))
    }

    pub async fn replace_group(&self, t: TenantId, id: &str, body: &Value) -> Result<ScimReply> {
        let current = self
            .directory
            .get_group(t, id)
            .await?
            .ok_or_else(ScimError::not_found)?;
        let name = clean_name(text(body, "displayName").ok_or_else(|| {
            ScimError::new(400, Some("invalidValue"), "displayName is required")
        })?)?;
        if self.name_taken(t, &name, Some(id)).await? {
            return Err(ScimError::new(
                409,
                Some("uniqueness"),
                "displayName is already in use",
            ));
        }
        let mut members = self.members_of(t, body).await?;
        members.sort();
        members.dedup();
        let group = DirGroup {
            id: current.id.clone(),
            display_name: name,
            external_id: text(body, "externalId").map(str::to_owned),
            members,
        };
        self.store_group(t, &current, group).await
    }

    pub async fn patch_group(&self, t: TenantId, id: &str, body: &Value) -> Result<ScimReply> {
        let current = self
            .directory
            .get_group(t, id)
            .await?
            .ok_or_else(ScimError::not_found)?;
        let mut group = current.clone();
        for (op, path, value) in operations(body)? {
            let path_lc = path.as_deref().map(str::to_ascii_lowercase);
            match (path_lc.as_deref(), value) {
                (Some("displayname"), Some(v)) if op != "remove" => {
                    group.display_name = clean_name(v.as_str().unwrap_or_default())?;
                }
                (Some("externalid"), v) => {
                    group.external_id = if op == "remove" {
                        None
                    } else {
                        v.and_then(|v| v.as_str().map(str::to_owned))
                    };
                }
                (Some(p), v) if p == "members" || p.starts_with("members[") => {
                    // `members[value eq "<id>"]` names the member to remove.
                    let target = p
                        .strip_prefix("members[")
                        .and_then(|rest| rest.split('"').nth(1))
                        .map(str::to_owned);
                    match (op.as_str(), target, v) {
                        ("remove", Some(id), _) => {
                            group.members.retain(|m| m.to_string() != id);
                        }
                        ("remove", None, Some(list)) => {
                            for m in list.as_array().into_iter().flatten() {
                                if let Some(v) = text(m, "value") {
                                    group.members.retain(|x| x.to_string() != v);
                                }
                            }
                        }
                        ("remove", None, None) => group.members.clear(),
                        ("add", _, Some(list)) | ("replace", _, Some(list)) => {
                            let items: Vec<Value> = match list {
                                Value::Array(a) => a,
                                single => vec![single],
                            };
                            if op == "replace" {
                                group.members.clear();
                            }
                            for m in &items {
                                let person = self.member(t, m).await?;
                                if !group.members.contains(&person) {
                                    group.members.push(person);
                                }
                            }
                        }
                        _ => {
                            return Err(ScimError::invalid_syntax("unsupported members operation"));
                        }
                    }
                }
                (None, Some(Value::Object(map))) => {
                    if let Some(n) = map.get("displayName").and_then(Value::as_str) {
                        group.display_name = clean_name(n)?;
                    }
                    if let Some(list) = map.get("members") {
                        let mut wrapper = Map::new();
                        wrapper.insert("members".to_owned(), list.clone());
                        let add = self.members_of(t, &Value::Object(wrapper)).await?;
                        if op == "replace" {
                            group.members.clear();
                        }
                        for p in add {
                            if !group.members.contains(&p) {
                                group.members.push(p);
                            }
                        }
                    }
                }
                _ => return Err(ScimError::invalid_syntax("unsupported operation")),
            }
        }
        if !group
            .display_name
            .eq_ignore_ascii_case(&current.display_name)
            && self.name_taken(t, &group.display_name, Some(id)).await?
        {
            return Err(ScimError::new(
                409,
                Some("uniqueness"),
                "displayName is already in use",
            ));
        }
        group.members.sort();
        group.members.dedup();
        self.store_group(t, &current, group).await
    }

    async fn store_group(
        &self,
        t: TenantId,
        before: &DirGroup,
        group: DirGroup,
    ) -> Result<ScimReply> {
        self.directory.put_group(t, group.clone()).await?;
        let affected: BTreeSet<PersonId> = before
            .members
            .iter()
            .chain(group.members.iter())
            .copied()
            .collect();
        self.recompute(t, affected).await?;
        let users = self.users_by_id(t).await?;
        Ok(ok(self.group_json(&group, &users)))
    }

    pub async fn delete_group(&self, t: TenantId, id: &str) -> Result<ScimReply> {
        let group = self
            .directory
            .get_group(t, id)
            .await?
            .ok_or_else(ScimError::not_found)?;
        self.directory.delete_group(t, id).await?;
        self.recompute(t, group.members.iter().copied().collect())
            .await?;
        Ok(ScimReply {
            status: 204,
            body: None,
            location: None,
        })
    }
}

fn valid_user_name(name: &str) -> Result<()> {
    let ok = name.len() <= MAX_NAME
        && name.matches('@').count() == 1
        && !name.starts_with('@')
        && !name.ends_with('@')
        && !name.chars().any(|c| c.is_control() || c.is_whitespace());
    if ok {
        Ok(())
    } else {
        Err(ScimError::new(
            400,
            Some("invalidValue"),
            "userName must be an email address",
        ))
    }
}

fn ok(body: Value) -> ScimReply {
    ScimReply {
        status: 200,
        body: Some(body),
        location: None,
    }
}

fn list_body(resources: Vec<Value>, total: usize, start: usize) -> Value {
    json!({
        "schemas": [LIST_SCHEMA],
        "totalResults": total,
        "startIndex": start,
        "itemsPerPage": resources.len(),
        "Resources": resources,
    })
}
