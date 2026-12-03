//! Erasure, roles, search index and Slack mapping routes (spec 0048). Thin: each handler
//! authorizes (the graph decides), delegates to the runtime and leaves an audit entry.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::Utc;
use ko_kernel::{
    Actor, BranchName, Cause, KernelType, Label, LabelSet, Person, PersonId, Record, Role, Source,
    SourceId,
};
use ko_policy::{Action, Resource};
use ko_store::Ref;
use ko_worker::Job;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::ApiState;
use crate::audit;
use crate::auth::{ApiJson, Authed};
use crate::error::ApiError;
use crate::routes::settle;
use crate::skills::require_admin;
use crate::views::parse_id;

type ApiResult<T> = Result<T, ApiError>;

// ---------------------------------------------------------------- erasure

/// `DELETE /v1/sources/{id}`: erases a source. Allowed to its author and to anyone with
/// `Action::Erase` (admins). A source the caller cannot read is a 404, like a missing one.
pub async fn erase_source(
    State(state): State<ApiState>,
    auth: Authed,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let id: SourceId = parse_id(&id)?;
    let ctx = auth.ctx();
    // Not found and not readable look the same.
    let view = auth.rt.graph.view(&ctx, &Ref::main()).await?;
    let readable = view
        .node(id.into())
        .await?
        .is_some_and(|n| n.ty.as_str() == Source::TYPE);
    if !readable {
        return Err(ApiError::not_found());
    }
    let erasure = auth.rt.erase_source(&ctx, id, Utc::now()).await?;
    if erasure.already_erased {
        // Nothing was written; the audit entry still records that it was asked.
        audit::record(
            &auth,
            "erase_source",
            json!({ "source": id, "already_erased": true }),
        )
        .await?;
    }
    settle(&state).await;
    Ok(Json(json!({
        "source": id,
        "already_erased": erasure.already_erased,
        "retracted_claims": erasure.retracted_claims,
    })))
}

/// `POST /v1/people/{id}/erase`: erases every source the person authored. Admin
/// (`Action::Erase`).
pub async fn erase_person(
    State(state): State<ApiState>,
    auth: Authed,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let person: PersonId = parse_id(&id)?;
    let ctx = auth.ctx();
    let view = auth.rt.graph.view(&ctx, &Ref::main()).await?;
    // The graph lets a person erase their own sources one by one; erasing everything a person
    // wrote is the admin's call (`Action::Erase`), including for their own.
    auth.rt.graph.authorizer().authorize(
        view.principal(),
        Action::Erase,
        &Resource::of_type("Source"),
        (),
    )?;
    if view.record::<Person>(person.into()).await?.is_none() {
        return Err(ApiError::not_found());
    }
    let erasure = auth.rt.erase_person(&ctx, person, Utc::now()).await?;
    audit::record(
        &auth,
        "erase_person",
        json!({
            "person": person,
            "sources_erased": erasure.sources_erased.len(),
            "already_erased": erasure.already_erased,
        }),
    )
    .await?;
    settle(&state).await;
    Ok(Json(json!({
        "person": person,
        "sources_erased": erasure.sources_erased,
        "already_erased": erasure.already_erased,
        "retracted_claims": erasure.retracted_claims,
    })))
}

// ---------------------------------------------------------------- roles

/// The label every role record is stored with must never be one a human can be cleared for.
const SYSTEM_LABEL: &str = "internal";
const MAX_CLEARANCES: usize = 32;

fn role_json(role: &Role) -> Value {
    json!({
        "name": role.name,
        "clearances": role.clearances.iter().map(Label::as_str).collect::<Vec<_>>(),
    })
}

/// `GET /v1/roles`: the tenant's roles and their label clearances. Admin.
pub async fn list_roles(auth: Authed) -> ApiResult<Json<Value>> {
    require_admin(&auth).await?;
    let view = auth.rt.graph.view(&auth.ctx(), &Ref::main()).await?;
    let mut roles: Vec<Role> = view
        .records::<Role>()
        .await?
        .into_iter()
        .map(|r| r.into_inner().value)
        .collect();
    roles.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Json(json!({
        "roles": roles.iter().map(role_json).collect::<Vec<_>>(),
    })))
}

#[derive(Deserialize)]
pub struct ClearancesBody {
    clearances: Vec<String>,
}

/// `PUT /v1/roles/{role}/clearances`: replaces the sensitivity labels the role is cleared
/// for. Admin. Takes effect on the next request of everyone holding the role (principals are
/// built from the graph each time). The system label is refused.
pub async fn put_clearances(
    State(state): State<ApiState>,
    auth: Authed,
    Path(name): Path<String>,
    ApiJson(body): ApiJson<ClearancesBody>,
) -> ApiResult<Json<Value>> {
    require_admin(&auth).await?;
    if body.clearances.len() > MAX_CLEARANCES {
        return Err(ApiError::bad_request("too many clearances"));
    }
    let mut labels = LabelSet::empty();
    for raw in &body.clearances {
        let raw = raw.trim();
        let label = Label::new(raw).map_err(|_| {
            ApiError::bad_request(
                "a clearance is a lowercase label: letters, digits, `_`, `:` or `-`",
            )
        })?;
        if label.as_str() == SYSTEM_LABEL {
            return Err(ApiError::bad_request(
                "the system label cannot be granted to a role",
            ));
        }
        labels.insert(label);
    }
    let sys = auth.rt.system_ctx();
    let actor = Actor::Person(auth.identity.person);
    let message = format!("role clearances: {name}");
    for _ in 0..5 {
        let view = auth.rt.graph.view(&auth.ctx(), &Ref::main()).await?;
        let role: Record<Role> = view
            .records::<Role>()
            .await?
            .into_iter()
            .map(|r| r.into_inner())
            .find(|r| r.value.name == name)
            .ok_or_else(ApiError::not_found)?;
        let mut updated = role;
        updated.value.clearances = labels.clone();
        let mut tx = auth
            .rt
            .graph
            .tx_on_behalf_at(&sys, &BranchName::main(), actor.clone(), view.commit())
            .await?;
        tx.put(updated)?;
        match tx
            .commit_at(Cause::Human, &message, Vec::new(), Utc::now())
            .await
        {
            Err(ko_graph::GraphError::Store(ko_store::StoreError::HeadMoved { .. })) => continue,
            other => {
                other?;
                settle(&state).await;
                return Ok(Json(json!({
                    "role": name,
                    "clearances": labels.iter().map(Label::as_str).collect::<Vec<_>>(),
                })));
            }
        }
    }
    Err(ApiError::conflict(
        "head_moved",
        "the branch changed; retry",
    ))
}

// ---------------------------------------------------------------- search index

/// `POST /v1/admin/reindex`: queues `Job::Reindex` for the tenant. 202 with the job id; 503
/// when the queue cannot take it. Admin.
pub async fn reindex(
    State(state): State<ApiState>,
    auth: Authed,
) -> ApiResult<(StatusCode, Json<Value>)> {
    require_admin(&auth).await?;
    let job = state
        .runtime
        .queue()
        .enqueue(Job::Reindex {
            tenant: auth.rt.tenant.id,
        })
        .await
        .map_err(ko_worker::RuntimeError::from)?;
    audit::record(&auth, "reindex", json!({ "job": job })).await?;
    settle(&state).await;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "job": job, "index": state.runtime.index().is_some() })),
    ))
}
