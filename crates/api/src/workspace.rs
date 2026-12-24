//! A second workspace on the same server, made from the environment (spec 0236, ADR 0025).
//!
//! `KO_WORKSPACE_ADMIN_EMAIL` is the switch: while it is unset nothing here does anything. When
//! it is set, the workspace `KO_WORKSPACE_SLUG` (default `main`) is made once, empty, with that
//! address as its admin, beside the bootstrap workspace (`KO_DEV_TENANT`) and separate from it.
//! Every later start finds it and changes nothing.
//!
//! One address belongs to one workspace (ADR 0022), so an address another workspace has is
//! refused. A mistake here never stops the server or touches another workspace: it is one line at
//! error level, which names the setting and never the address.

use chrono::{DateTime, Utc};
use ko_auth::normalize_email;
use ko_control::{TenantStatus, validate_tenant_name};
use ko_kernel::{Person, PersonId, Region};
use ko_worker::{NewTenant, RuntimeError};

use crate::ApiState;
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
}

impl std::fmt::Debug for WorkspaceSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceSettings")
            .field("slug", &self.slug)
            .field("name", &self.name)
            .field("admin_email", &"..")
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
        Ok(Some(Self {
            slug,
            name,
            admin_email,
        }))
    }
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
                Bootstrap::Added | Bootstrap::NotNeeded | Bootstrap::NoWorkspace => {}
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

/// Reads the settings and makes the workspace beside the start, so a start is no slower for it.
/// The process stays up until it is done.
pub(crate) fn spawn_from_env(state: &ApiState) {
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
        match ensure_workspace(&state, &settings, Utc::now()).await {
            Ok(outcome) => tracing::info!(
                workspace = %settings.slug,
                ?outcome,
                "KO_WORKSPACE_ADMIN_EMAIL checked"
            ),
            Err(e) => tracing::error!(
                workspace = %settings.slug,
                reason = %e.message,
                "the workspace of KO_WORKSPACE_ADMIN_EMAIL was not made"
            ),
        }
    });
}
