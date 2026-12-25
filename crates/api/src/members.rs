//! Members and admins (spec 0208, ADR 0022): who is in the workspace, who administers it, and
//! how a person gets in without a domain rule.
//!
//! A member is a `Person` node with an email; admin is the role `admin`. Every route here is
//! admin only, audited with ids (never an address), and answers in the usual error shape.
//! Addresses appear only in these responses and in the mail itself.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::Utc;
use ko_auth::normalize_email;
use ko_auth::{ADMIN_LINK_TTL, Directory, DirectoryError, EMAIL_LINK_TTL, NewUser, UserUpdate};
use ko_kernel::{PersonId, TenantId};
use ko_worker::Job;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::audit;
use crate::auth::{ApiJson, Authed, Identity};
use crate::directory::{AdminRow, ApiDirectory, Member};
use crate::error::ApiError;
use crate::magic::{issue_link, link_for, plausible_email, send_in_background};
use crate::routes::settle;
use crate::signin::{SignIn, erased_at_sign_in, not_configured};
use crate::skills::require_admin;
use crate::views::parse_id;
use crate::{ApiExtras, ApiState};

type ApiResult<T> = Result<T, ApiError>;

const MAX_NAME_CHARS: usize = 200;

pub(crate) fn directory_error(e: DirectoryError) -> ApiError {
    match e {
        DirectoryError::NotFound => ApiError::not_found(),
        DirectoryError::Conflict => {
            ApiError::conflict("already_member", "this person is already a member")
        }
        DirectoryError::Backend(text) => {
            // The text can name a person's address: it goes to the log only through `Display`
            // of lower errors, which carry ids and never addresses; still, keep it terse.
            tracing::error!(error = %text, "members: directory failure");
            ApiError::internal()
        }
    }
}

fn sign_in(state: &ApiState) -> ApiResult<&SignIn> {
    state.auth.sign_in().ok_or_else(not_configured)
}

fn last_admin() -> ApiError {
    ApiError::conflict(
        "last_admin",
        "this is the last active admin; make someone else an admin first",
    )
}

fn scim_managed() -> ApiError {
    ApiError::conflict(
        "scim_managed",
        "your identity provider manages this; change it there",
    )
}

fn member_json(m: &Member) -> Value {
    json!({
        "id": m.id,
        "name": m.name,
        "email": m.email,
        "admin": m.admin,
        "active": m.active,
        "last_sign_in": m.last_sign_in.map(|t| t.to_rfc3339()),
        "invited_by": m.invited_by,
        "pending": m.pending,
    })
}

async fn find_member(dir: &ApiDirectory, tenant: TenantId, id: PersonId) -> ApiResult<Member> {
    dir.members(tenant)
        .await
        .map_err(directory_error)?
        .into_iter()
        .find(|m| m.id == id)
        .ok_or_else(ApiError::not_found)
}

/// The admins that count for the last-admin rule: active, not erased, and not the operator's
/// break-glass identity (a dev token's person is not an admin member).
async fn counted_admins(
    state: &ApiState,
    dir: &ApiDirectory,
    tenant: TenantId,
) -> ApiResult<Vec<AdminRow>> {
    let mut counted = Vec::new();
    for row in dir.admin_rows(tenant).await.map_err(directory_error)? {
        if !row.active
            || state.auth.is_break_glass(&Identity {
                tenant,
                person: row.id,
            })
        {
            continue;
        }
        if erased_at_sign_in(state, tenant, row.id).await? {
            continue;
        }
        counted.push(row);
    }
    Ok(counted)
}

/// 409 `last_admin` if `target` currently counts as an admin and nobody else does.
async fn refuse_if_last_admin(
    state: &ApiState,
    dir: &ApiDirectory,
    tenant: TenantId,
    target: PersonId,
) -> ApiResult<()> {
    let counted = counted_admins(state, dir, tenant).await?;
    if counted.iter().any(|r| r.id == target) && counted.iter().all(|r| r.id == target) {
        return Err(last_admin());
    }
    Ok(())
}

// ---------------------------------------------------------------- routes

/// `GET /v1/members`: `{ members: [{id, name, email, admin, active, last_sign_in, invited_by,
/// pending}], scim_managed, magic_link }`. Admin.
pub async fn list(State(state): State<ApiState>, auth: Authed) -> ApiResult<Json<Value>> {
    require_admin(&auth).await?;
    let si = sign_in(&state)?;
    let tenant = auth.identity.tenant;
    let members = si
        .directory()
        .members(tenant)
        .await
        .map_err(directory_error)?;
    Ok(Json(json!({
        "members": members.iter().map(member_json).collect::<Vec<_>>(),
        "scim_managed": si.directory().scim_managed(tenant).await.map_err(directory_error)?,
        "magic_link": si.magic_links_on(),
    })))
}

#[derive(Deserialize)]
pub struct NewMember {
    email: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    admin: bool,
    #[serde(default)]
    send_link: bool,
}

pub(crate) fn clean_name(raw: &str) -> ApiResult<String> {
    let name = raw.trim();
    if name.is_empty()
        || name.chars().count() > MAX_NAME_CHARS
        || name.chars().any(char::is_control)
    {
        return Err(ApiError::bad_request(
            "name must be 1 to 200 characters without control characters",
        ));
    }
    Ok(name.to_owned())
}

#[derive(Deserialize)]
pub struct OwnName {
    display_name: String,
}

/// `PATCH /v1/me {display_name}` -> `{display_name}`. Anyone signed in names themselves: the name a
/// sign-in made from the start of the address (spec 0208) is replaced by what the person types when
/// the UI first asks. 400 for an empty or over-long name; 409 `scim_managed` when the identity
/// provider owns names; 404 `not_configured` without sign-in.
pub async fn rename_self(
    State(state): State<ApiState>,
    auth: Authed,
    ApiJson(body): ApiJson<OwnName>,
) -> ApiResult<Json<Value>> {
    let name = clean_name(&body.display_name)?;
    let si = sign_in(&state)?;
    let dir = si.directory();
    let tenant = auth.identity.tenant;
    if dir.scim_managed(tenant).await.map_err(directory_error)? {
        return Err(scim_managed());
    }
    let person = auth.identity.person;
    dir.update_user(
        tenant,
        person,
        UserUpdate {
            display_name: Some(name.clone()),
            ..UserUpdate::default()
        },
    )
    .await
    .map_err(directory_error)?;
    audit::record(&auth, "member_named_self", json!({ "person": person })).await?;
    Ok(Json(json!({ "display_name": name })))
}

/// `POST /v1/members {email, name?, admin?, send_link?}` -> 201 `{member, link_sent}`. Admin.
///
/// 409 `scim_managed` (the identity provider adds people), `already_member` (a live person has
/// the address here) or `email_in_use` (another workspace has it, or owns its domain).
pub async fn invite(
    State(state): State<ApiState>,
    auth: Authed,
    ApiJson(body): ApiJson<NewMember>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    require_admin(&auth).await?;
    let si = sign_in(&state)?;
    let dir = si.directory();
    let tenant = auth.identity.tenant;
    let email = normalize_email(&body.email);
    if !plausible_email(&email) {
        return Err(ApiError::bad_request("that is not an email address"));
    }
    let name = match body.name.as_deref() {
        Some(n) => clean_name(n)?,
        None => clean_name(email.split('@').next().unwrap_or(&email))?,
    };
    if dir.scim_managed(tenant).await.map_err(directory_error)? {
        return Err(scim_managed());
    }
    // One email, one workspace.
    if let Some((owner, _)) = dir.workspace_of(&email).await.map_err(directory_error)? {
        return Err(if owner == tenant {
            ApiError::conflict("already_member", "this person is already a member")
        } else {
            email_in_use()
        });
    }
    if let Some(by_domain) = state
        .runtime
        .registry()
        .by_email(&email)
        .await
        .map_err(|e| ApiError::from(ko_worker::RuntimeError::from(e)))?
        && by_domain.id != tenant
    {
        return Err(email_in_use());
    }
    let user = dir
        .create_user(
            tenant,
            NewUser {
                user_name: email.clone(),
                display_name: name,
                external_id: None,
                active: true,
            },
        )
        .await
        .map_err(directory_error)?;
    dir.mark_invited(tenant, user.id, Some(auth.identity.person), Utc::now())
        .await
        .map_err(directory_error)?;
    if body.admin {
        dir.set_admin(tenant, user.id, true)
            .await
            .map_err(directory_error)?;
    }
    audit::record(
        &auth,
        "member_invited",
        json!({ "person": user.id, "admin": body.admin }),
    )
    .await?;
    if body.admin {
        audit::record(&auth, "member_admin_granted", json!({ "person": user.id })).await?;
    }
    let mut link_sent = false;
    if body.send_link
        && si.mailer.is_some()
        && let Some(token) = issue_link(si, tenant, user.id, EMAIL_LINK_TTL).await?
    {
        send_in_background(si, &email, &token, EMAIL_LINK_TTL).await;
        link_sent = true;
    }
    settle(&state).await;
    let member = find_member(dir, tenant, user.id).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "member": member_json(&member), "link_sent": link_sent })),
    ))
}

fn email_in_use() -> ApiError {
    ApiError::conflict(
        "email_in_use",
        "this email address belongs to another workspace",
    )
}

#[derive(Deserialize)]
pub struct MemberChange {
    #[serde(default)]
    admin: Option<bool>,
    #[serde(default)]
    active: Option<bool>,
    #[serde(default)]
    name: Option<String>,
}

/// `PATCH /v1/members/{id} {admin?, active?, name?}` -> the member. Admin.
///
/// 409 `last_admin`: the last active admin cannot be demoted or deactivated (not even by
/// themselves). 409 `break_glass_identity`: the operator's own identity cannot be demoted or
/// deactivated here. 409 `scim_managed`: with SCIM on, the provider owns names, activation and
/// an admin role a group granted.
pub async fn change(
    State(state): State<ApiState>,
    auth: Authed,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<MemberChange>,
) -> ApiResult<Json<Value>> {
    require_admin(&auth).await?;
    let si = sign_in(&state)?;
    let dir = si.directory();
    let tenant = auth.identity.tenant;
    let person: PersonId = parse_id(&id)?;
    if body.admin.is_none() && body.active.is_none() && body.name.is_none() {
        return Err(ApiError::bad_request(
            "give at least one of admin, active, name",
        ));
    }
    let name = body.name.as_deref().map(clean_name).transpose()?;
    let current = find_member(dir, tenant, person).await?;
    let scim = dir.scim_managed(tenant).await.map_err(directory_error)?;
    if scim && (body.active.is_some() || name.is_some()) {
        return Err(scim_managed());
    }
    if scim && body.admin == Some(false) && current.scim_admin {
        return Err(scim_managed());
    }
    let removes_admin = body.admin == Some(false) && current.admin;
    let deactivates = body.active == Some(false) && current.active;
    if removes_admin || deactivates {
        if state.auth.is_break_glass(&Identity { tenant, person }) {
            return Err(ApiError::conflict(
                "break_glass_identity",
                "this person holds the operator's dev token and cannot be changed here",
            ));
        }
        // Checked on what the workspace has now, before anything is written.
        refuse_if_last_admin(&state, dir, tenant, person).await?;
    }

    if let Some(name) = name
        && name != current.name
    {
        dir.update_user(
            tenant,
            person,
            UserUpdate {
                display_name: Some(name),
                ..UserUpdate::default()
            },
        )
        .await
        .map_err(directory_error)?;
        audit::record(&auth, "member_renamed", json!({ "person": person })).await?;
    }
    if let Some(admin) = body.admin
        && dir
            .set_admin(tenant, person, admin)
            .await
            .map_err(directory_error)?
    {
        let action = if admin {
            "member_admin_granted"
        } else {
            "member_admin_removed"
        };
        audit::record(&auth, action, json!({ "person": person })).await?;
    }
    if let Some(active) = body.active
        && active != current.active
    {
        dir.update_user(
            tenant,
            person,
            UserUpdate {
                active: Some(active),
                ..UserUpdate::default()
            },
        )
        .await
        .map_err(directory_error)?;
        if !active {
            end_access(&state, si, tenant, person).await?;
        }
        let action = if active {
            "member_reactivated"
        } else {
            "member_deactivated"
        };
        audit::record(&auth, action, json!({ "person": person })).await?;
    }
    settle(&state).await;
    let member = find_member(dir, tenant, person).await?;
    Ok(Json(member_json(&member)))
}

/// Ends every session and pending link of the person at once.
async fn end_access(
    state: &ApiState,
    si: &SignIn,
    tenant: TenantId,
    person: PersonId,
) -> ApiResult<()> {
    state.auth.revoke(&Identity { tenant, person }).await?;
    si.magic.revoke_person(person).await.map_err(|e| {
        tracing::error!(error = %e, "could not delete a person's sign-in links");
        ApiError::internal()
    })?;
    Ok(())
}

/// `POST /v1/members/{id}/signin-link` -> 201 `{url, expires_at, expires_in_seconds}`. Admin.
///
/// A one-time link (30 minutes) for the admin to hand over. Works with no mail provider; with one,
/// the person is also told by mail that an admin made a link for them (spec 0217). `url`
/// is absolute when `KO_PUBLIC_URL` is set, a path otherwise. 409 `member_inactive` for a
/// deactivated person; 429 `too_many_links` at five live links.
pub async fn signin_link(
    State(state): State<ApiState>,
    auth: Authed,
    Path(id): Path<String>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    require_admin(&auth).await?;
    let si = sign_in(&state)?;
    let tenant = auth.identity.tenant;
    let person: PersonId = parse_id(&id)?;
    let member = find_member(si.directory(), tenant, person).await?;
    if erased_at_sign_in(&state, tenant, person).await? {
        return Err(ApiError::not_found());
    }
    if !member.active {
        return Err(ApiError::conflict(
            "member_inactive",
            "this person is deactivated; reactivate them first",
        ));
    }
    let token = issue_link(si, tenant, person, ADMIN_LINK_TTL)
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_links",
                "this person already has five unused sign-in links",
            )
        })?;
    // Spec 0217: the person is told by mail (when mail is configured) that an admin can now sign
    // in as them, and the ledger line names whom the link was for and whether they were told.
    let told = si.magic_links_on() && person != auth.identity.person;
    let note = if told {
        format!("person {person}, told by email")
    } else {
        format!("person {person}")
    };
    audit::record_noted(
        &auth,
        "member_signin_link",
        &note,
        json!({ "person": person, "told": told }),
    )
    .await?;
    if told {
        let admin_name = find_member(si.directory(), tenant, auth.identity.person)
            .await
            .ok()
            .map(|m| m.name);
        crate::magic::send_mail_in_background(
            si,
            ko_auth::admin_link_mail(&member.email, admin_name.as_deref(), ADMIN_LINK_TTL),
        )
        .await;
    }
    let expires = si.now() + ADMIN_LINK_TTL;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "url": link_for(si, &token),
            "expires_at": expires.to_rfc3339(),
            "expires_in_seconds": ADMIN_LINK_TTL.num_seconds(),
        })),
    ))
}

/// `POST /v1/people/{id}/erase`: the erase route of spec 0048, with two additions of spec 0208.
/// The last active admin cannot be erased (409 `last_admin`), and erasing a person also removes
/// their email address from the graph (an erasure commit, so the purge reaches older stored
/// versions) and deletes their pending sign-in links. The response gains `email_removed` and
/// `signin_links_revoked`.
pub async fn erase_person(
    State(state): State<ApiState>,
    extras: axum::Extension<Arc<ApiExtras>>,
    auth: Authed,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let Some(si) = state.auth.sign_in() else {
        return crate::admin::erase_person(State(state), extras, auth, Path(id)).await;
    };
    let person: PersonId = parse_id(&id)?;
    let tenant = auth.identity.tenant;
    // The graph decides who may erase; the rule below answers only an admin.
    require_admin(&auth).await?;
    refuse_if_last_admin(&state, si.directory(), tenant, person).await?;
    let Json(mut response) =
        crate::admin::erase_person(State(state.clone()), extras, auth, Path(id)).await?;
    let revoked = si.magic.revoke_person(person).await.map_err(|e| {
        tracing::error!(error = %e, "could not delete an erased person's sign-in links");
        ApiError::internal()
    })?;
    let removed = match si.directory().erase_email(tenant, person, Utc::now()).await {
        Ok(commit) => {
            if commit.is_some() {
                // The marked commit is purged like the other erasure commits.
                if let Err(e) = state
                    .runtime
                    .queue()
                    .enqueue(Job::PurgeErased { tenant })
                    .await
                {
                    tracing::error!(error = %e, "could not queue the purge of an erased email");
                }
            }
            true
        }
        Err(e) => {
            tracing::error!(error = %e, "could not remove an erased person's email");
            false
        }
    };
    if let Some(map) = response.as_object_mut() {
        map.insert("email_removed".to_owned(), json!(removed));
        map.insert("signin_links_revoked".to_owned(), json!(revoked));
    }
    Ok(Json(response))
}

// ---------------------------------------------------------------- first admin

/// What [`bootstrap_admin`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bootstrap {
    /// The address is now an active admin member.
    Added,
    /// The workspace already has an active admin member (the operator's break-glass identity
    /// does not count): nothing changed.
    NotNeeded,
    /// No workspace with that slug, or sign-in is not set up on this server: nothing changed.
    NoWorkspace,
    /// The workspace has no active admin member, but the address belongs to another workspace:
    /// nothing changed.
    AddressElsewhere,
}

/// `KO_BOOTSTRAP_ADMIN_EMAIL` (spec 0208): if the workspace `slug` has no active admin member
/// (one who is not the operator's break-glass identity, not erased), `email` is added as an
/// admin member; an existing person with that email is reactivated and made admin instead.
/// Idempotent. The address is never logged.
pub async fn bootstrap_admin(
    state: &ApiState,
    slug: &str,
    email: &str,
) -> Result<Bootstrap, ApiError> {
    let email = normalize_email(email);
    if !plausible_email(&email) {
        return Err(ApiError::bad_request(
            "KO_BOOTSTRAP_ADMIN_EMAIL is not an email address",
        ));
    }
    let Some(si) = state.auth.sign_in() else {
        return Ok(Bootstrap::NoWorkspace);
    };
    let Some(tenant) = state
        .runtime
        .registry()
        .by_slug(slug)
        .await
        .map_err(|e| ApiError::from(ko_worker::RuntimeError::from(e)))?
    else {
        return Ok(Bootstrap::NoWorkspace);
    };
    crate::startup::mark("first admin: workspace found");
    let dir = si.directory();
    let tenant = tenant.id;
    let counted: BTreeSet<PersonId> = counted_admins(state, dir, tenant)
        .await?
        .into_iter()
        .map(|r| r.id)
        .collect();
    crate::startup::mark("first admin: admins counted");
    let members = dir.members(tenant).await.map_err(directory_error)?;
    crate::startup::mark("first admin: members read");
    if members.iter().any(|m| counted.contains(&m.id)) {
        return Ok(Bootstrap::NotNeeded);
    }
    match members.iter().find(|m| m.email == email) {
        Some(existing) => {
            if !existing.active {
                dir.update_user(
                    tenant,
                    existing.id,
                    UserUpdate {
                        active: Some(true),
                        ..UserUpdate::default()
                    },
                )
                .await
                .map_err(directory_error)?;
            }
            dir.set_admin(tenant, existing.id, true)
                .await
                .map_err(directory_error)?;
        }
        None => {
            // One address, one workspace (ADR 0022): the address may have moved on (spec 0237).
            if let Some((other, _)) = dir.workspace_of(&email).await.map_err(directory_error)?
                && other != tenant
            {
                tracing::warn!(%tenant, "no admin member was added: the address of the setting belongs to another workspace");
                return Ok(Bootstrap::AddressElsewhere);
            }
            let user = dir
                .create_user(
                    tenant,
                    NewUser {
                        user_name: email.clone(),
                        display_name: clean_name(email.split('@').next().unwrap_or("member"))?,
                        external_id: None,
                        active: true,
                    },
                )
                .await
                .map_err(directory_error)?;
            dir.mark_invited(tenant, user.id, None, Utc::now())
                .await
                .map_err(directory_error)?;
            dir.set_admin(tenant, user.id, true)
                .await
                .map_err(directory_error)?;
        }
    }
    tracing::info!(%tenant, "the first admin member was added from KO_BOOTSTRAP_ADMIN_EMAIL");
    Ok(Bootstrap::Added)
}
