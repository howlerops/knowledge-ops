//! A second workspace on the same server, made from the environment (spec 0236, ADR 0025).
//!
//! `KO_WORKSPACE_ADMIN_EMAIL` is the switch: while it is unset nothing here does anything. When
//! it is set, the workspace `KO_WORKSPACE_SLUG` (default `main`) is made once, empty, with that
//! address as its admin, beside the bootstrap workspace (`KO_DEV_TENANT`) and separate from it.
//! Every later start finds it and changes nothing.
//!
//! One address belongs to one workspace (ADR 0022), so an address another workspace has is
//! refused, unless `KO_BOOTSTRAP_ADMIN_MOVE_TO` gives the bootstrap workspace's member who has it
//! another one first (spec 0237): the same person, with everything they have, under a new address.
//! A mistake here never stops the server or touches another workspace: it is one line at
//! error level, which names the setting and never the address.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use ko_auth::normalize_email;
use ko_control::{TenantStatus, validate_tenant_name};
use ko_kernel::{Actor, Person, PersonId, Region};
use ko_worker::{NewTenant, RuntimeError};

use crate::ApiState;
use crate::ChangeRequests;
use crate::error::ApiError;
use crate::magic::plausible_email;
use crate::members::{Bootstrap, bootstrap_admin, clean_name, directory_error};

/// The workspace the environment asks for.
#[derive(Clone, PartialEq, Eq)]
pub struct WorkspaceSettings {
    pub slug: String,
    /// The name it is made with; renaming it later in Settings is kept.
    pub name: String,
    pub admin_email: String,
    /// The bootstrap workspace (`KO_DEV_TENANT`).
    pub bootstrap_slug: String,
    /// The new address of the bootstrap workspace's member who has `admin_email`, if any does.
    pub move_to: Option<String>,
}

impl std::fmt::Debug for WorkspaceSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceSettings")
            .field("slug", &self.slug)
            .field("name", &self.name)
            .field("admin_email", &"..")
            .field("bootstrap_slug", &self.bootstrap_slug)
            .field("move_to", &self.move_to.as_ref().map(|_| ".."))
            .finish()
    }
}

/// What [`ensure_workspace`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceOutcome {
    /// Made now, with its admin.
    Created,
    /// It was there already.
    Existing,
}

impl WorkspaceSettings {
    /// `None` when `KO_WORKSPACE_ADMIN_EMAIL` is unset. An error names the setting, not its value.
    pub fn from_lookup(get: &dyn Fn(&str) -> Option<String>) -> Result<Option<Self>, String> {
        let set = |name: &str| {
            get(name)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let Some(email) = set("KO_WORKSPACE_ADMIN_EMAIL") else {
            return Ok(None);
        };
        let admin_email = normalize_email(&email);
        if !plausible_email(&admin_email) {
            return Err("KO_WORKSPACE_ADMIN_EMAIL is not an email address".to_owned());
        }
        let slug = set("KO_WORKSPACE_SLUG").unwrap_or_else(|| "main".to_owned());
        let bootstrap = set("KO_DEV_TENANT").unwrap_or_else(|| "dev".to_owned());
        if slug == bootstrap {
            return Err("KO_WORKSPACE_SLUG is the bootstrap workspace (KO_DEV_TENANT)".to_owned());
        }
        let name = set("KO_WORKSPACE_NAME").unwrap_or_else(|| slug.clone());
        let name = validate_tenant_name(&name).map_err(|e| format!("KO_WORKSPACE_NAME: {e}"))?;
        let move_to = set("KO_BOOTSTRAP_ADMIN_MOVE_TO").map(|raw| normalize_email(&raw));
        match &move_to {
            Some(to) if !plausible_email(to) => {
                return Err("KO_BOOTSTRAP_ADMIN_MOVE_TO is not an email address".to_owned());
            }
            Some(to) if *to == admin_email => {
                return Err(
                    "KO_BOOTSTRAP_ADMIN_MOVE_TO is the address of KO_WORKSPACE_ADMIN_EMAIL"
                        .to_owned(),
                );
            }
            _ => {}
        }
        Ok(Some(Self {
            slug,
            name,
            admin_email,
            bootstrap_slug: bootstrap,
            move_to,
        }))
    }
}

/// Frees the address of `KO_WORKSPACE_ADMIN_EMAIL` (spec 0237): the bootstrap workspace's member who
/// has it gets the address of `KO_BOOTSTRAP_ADMIN_MOVE_TO` instead, and keeps their id, so also
/// their role, chats, files, tokens and sessions. `Ok(false)` when there is nothing to move, which
/// is every start after the move. Refused, with nothing changed, when the new address is taken.
pub async fn move_bootstrap_admin(
    state: &ApiState,
    requests: &dyn ChangeRequests,
    want: &WorkspaceSettings,
) -> Result<bool, ApiError> {
    let Some(to) = &want.move_to else {
        return Ok(false);
    };
    let si = state
        .auth
        .sign_in()
        .ok_or_else(crate::signin::not_configured)?;
    let dir = si.directory();
    let registry = state.runtime.registry();
    let control = |e| ApiError::from(RuntimeError::from(e));
    let Some(bootstrap) = registry
        .by_slug(&want.bootstrap_slug)
        .await
        .map_err(control)?
    else {
        return Ok(false);
    };
    let holder = match dir
        .workspace_of(&want.admin_email)
        .await
        .map_err(directory_error)?
    {
        Some((tenant, user)) if tenant == bootstrap.id => user.id,
        _ => return Ok(false),
    };
    if dir
        .scim_managed(bootstrap.id)
        .await
        .map_err(directory_error)?
    {
        return Err(ApiError::conflict(
            "managed_by_scim",
            "an identity provider manages the bootstrap workspace's people; change the address there",
        ));
    }
    let taken = dir
        .workspace_of(to)
        .await
        .map_err(directory_error)?
        .is_some()
        || registry
            .by_email(to)
            .await
            .map_err(control)?
            .is_some_and(|t| t.id != bootstrap.id);
    if taken {
        return Err(ApiError::conflict(
            "move_address_in_use",
            "KO_BOOTSTRAP_ADMIN_MOVE_TO already belongs to a member or a workspace; give another address",
        ));
    }
    // First what is kept by address, then the address: cut off in between, the next start sees the
    // old address still in place and does both again.
    requests
        .move_address(&want.bootstrap_slug, &want.admin_email, to)
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "the dev requests could not follow a changed address");
            ApiError::internal()
        })?;
    dir.change_email(bootstrap.id, holder, to)
        .await
        .map_err(directory_error)?;
    let rt = state.runtime.tenant(bootstrap.id).await?;
    // The change is made and in the ledger; a missing audit entry does not undo it.
    let audited = crate::audit::record_by(
        &rt,
        Actor::System,
        "member_email_changed",
        None,
        serde_json::json!({ "person": holder }),
    )
    .await;
    if audited.is_err() {
        tracing::warn!(
            "no audit entry for the changed address of the bootstrap workspace's member"
        );
    }
    Ok(true)
}

/// Makes the workspace if it is not there, with its admin; see the module text. Idempotent.
pub async fn ensure_workspace(
    state: &ApiState,
    want: &WorkspaceSettings,
    now: DateTime<Utc>,
) -> Result<WorkspaceOutcome, ApiError> {
    let si = state
        .auth
        .sign_in()
        .ok_or_else(crate::signin::not_configured)?;
    let dir = si.directory();
    let registry = state.runtime.registry();
    let control = |e| ApiError::from(RuntimeError::from(e));
    let existing = registry.by_slug(&want.slug).await.map_err(control)?;
    // One address, one workspace: another workspace's member, or its whole mail domain.
    let member_of = dir
        .workspace_of(&want.admin_email)
        .await
        .map_err(directory_error)?
        .map(|(tenant, _)| tenant);
    let domain_of = registry
        .by_email(&want.admin_email)
        .await
        .map_err(control)?
        .map(|t| t.id);
    let here = existing.as_ref().map(|t| t.id);
    if [member_of, domain_of]
        .into_iter()
        .flatten()
        .any(|t| Some(t) != here)
    {
        return Err(ApiError::conflict(
            "email_in_use",
            "KO_WORKSPACE_ADMIN_EMAIL already belongs to another workspace; give this one another address",
        ));
    }
    match existing {
        Some(t) if t.status == TenantStatus::Active => {
            // An active admin is left alone; a workspace that lost its only one gets this one.
            match bootstrap_admin(state, &want.slug, &want.admin_email).await? {
                Bootstrap::Added
                | Bootstrap::NotNeeded
                | Bootstrap::NoWorkspace
                | Bootstrap::AddressElsewhere => {}
            }
            Ok(WorkspaceOutcome::Existing)
        }
        Some(_) => Err(ApiError::conflict(
            "workspace_not_active",
            "the workspace of KO_WORKSPACE_SLUG is not active (its creation was cut off, or it was \
             suspended); choose another KO_WORKSPACE_SLUG",
        )),
        None => {
            let admin = Person {
                id: PersonId::new(),
                display_name: clean_name(want.admin_email.split('@').next().unwrap_or("admin"))?,
                email: Some(want.admin_email.clone()),
                manager: None,
                locale: None,
            };
            let person = admin.id;
            let tenant = state
                .runtime
                .provision(
                    NewTenant {
                        slug: want.slug.clone(),
                        name: want.name.clone(),
                        region: Region::new("dev"),
                        // No mail domain: nobody joins by signing in, only by invitation.
                        domains: Vec::new(),
                        regulated: false,
                        admin,
                    },
                    now,
                )
                .await?;
            dir.mark_invited(tenant.id, person, None, now)
                .await
                .map_err(directory_error)?;
            Ok(WorkspaceOutcome::Created)
        }
    }
}

/// The move, then the workspace. A move that is refused leaves the address taken, so the workspace is
/// refused too and the first reason is the one to report.
async fn run(
    state: &ApiState,
    requests: &dyn ChangeRequests,
    want: &WorkspaceSettings,
) -> (bool, Result<WorkspaceOutcome, ApiError>) {
    match move_bootstrap_admin(state, requests, want).await {
        Ok(moved) => (moved, ensure_workspace(state, want, Utc::now()).await),
        Err(e) => (false, Err(e)),
    }
}

/// What the last run did, in `KO_DATA_DIR/last-workspace.json`, for an operator without the log at
/// hand. Codes only, never an address. Failing to write it is a warning.
fn write_outcome(want: &WorkspaceSettings, moved: bool, done: &Result<WorkspaceOutcome, ApiError>) {
    let Some(dir) = std::env::var("KO_DATA_DIR").ok().filter(|d| !d.is_empty()) else {
        return;
    };
    let outcome = match done {
        Ok(WorkspaceOutcome::Created) => "created",
        Ok(WorkspaceOutcome::Existing) => "existing",
        Err(e) => e.code,
    };
    let report = serde_json::json!({
        "at": Utc::now().to_rfc3339(),
        "workspace": want.slug,
        "bootstrap_admin_moved": moved,
        "outcome": outcome,
    });
    let path = std::path::Path::new(&dir).join("last-workspace.json");
    if let Err(e) = std::fs::write(&path, report.to_string()) {
        tracing::warn!(error = %e, "cannot write last-workspace.json");
    }
}

/// Reads the settings and makes the workspace beside the start, so a start is no slower for it.
/// The process stays up until it is done.
pub(crate) fn spawn_from_env(state: &ApiState, requests: Arc<dyn ChangeRequests>) {
    let settings = match WorkspaceSettings::from_lookup(&|name| std::env::var(name).ok()) {
        Ok(Some(s)) => s,
        Ok(None) => return,
        Err(e) => {
            tracing::error!(reason = %e, "the workspace of KO_WORKSPACE_ADMIN_EMAIL was not made");
            return;
        }
    };
    let state = state.clone();
    let busy = crate::background_work();
    tokio::spawn(async move {
        let _busy = busy;
        let (moved, done) = run(&state, requests.as_ref(), &settings).await;
        write_outcome(&settings, moved, &done);
        match done {
            Ok(outcome) => tracing::info!(
                workspace = %settings.slug,
                ?outcome,
                bootstrap_admin_moved = moved,
                "KO_WORKSPACE_ADMIN_EMAIL checked"
            ),
            Err(e) => tracing::error!(
                workspace = %settings.slug,
                bootstrap_admin_moved = moved,
                reason = %e.message,
                "the workspace of KO_WORKSPACE_ADMIN_EMAIL was not made"
            ),
        }
    });
}
