//! Erasure, roles, search index and Slack mapping routes (spec 0048). Thin: each handler
//! authorizes (the graph decides), delegates to the runtime and leaves an audit entry.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::Utc;
use ko_kernel::{
    Actor, BranchName, Cause, CommitId, KernelType, Label, LabelSet, Person, PersonId, Record,
    Role, Source, SourceId,
};
use ko_policy::{Action, Resource};
use ko_store::Ref;
use ko_worker::{Job, PurgeInfo};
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

/// The `purge` object of an erase response and of `GET /v1/admin/erasures`: where the removal of
/// the erased text from stored history stands (ADR 0014). Times only, never text. `reason` is
/// present only while the store cannot purge at all. `blocked` (spec 0082) is present only
/// while the store refuses to purge because its storage cannot do it safely:
/// `"storage_cannot_purge_safely"`, never a path, bucket or text. `null` when no erasure commit was made
/// (a source shredded long ago by a connector, which has no commit of its own).
pub(crate) fn purge_json(info: Option<&PurgeInfo>) -> Value {
    let Some(info) = info else {
        return Value::Null;
    };
    let mut out = json!({
        "state": info.state.as_str(),
        "erased_at": info.erased_at.to_rfc3339(),
        "purged_at": info.purged_at.map(|t| t.to_rfc3339()),
        "due_at": info.due_at.to_rfc3339(),
    });
    if let (Some(reason), Some(map)) = (&info.reason, out.as_object_mut()) {
        map.insert("reason".to_owned(), json!(reason));
    }
    if let (Some(blocked), Some(map)) = (info.blocked, out.as_object_mut()) {
        map.insert("blocked".to_owned(), json!(blocked.as_str()));
    }
    out
}

/// The purge state of the erasure of `sources` and of any extra `commits`, after the queue ran.
pub(crate) async fn purge_of(
    auth: &Authed,
    sources: &[SourceId],
    commits: &[CommitId],
) -> ApiResult<Value> {
    let sys = auth.rt.system_ctx();
    let mut all: Vec<CommitId> = commits.to_vec();
    for source in sources {
        if let Some(commit) = auth.rt.graph.erasure_commit(&sys, *source).await? {
            all.push(commit);
        }
    }
    let info = auth.rt.purge_info(&all, Utc::now()).await?;
    Ok(purge_json(info.as_ref()))
}

/// `GET /v1/admin/erasures`: every erasure, newest first: its kind (`source`, `person`, `file`
/// or `connector`), the sources it erased, the person or file it was for, and its `purge`
/// object. Ids and times only. Admin (the same check as the audit export).
pub async fn list_erasures(auth: Authed) -> ApiResult<Json<Value>> {
    require_admin(&auth).await?;
    let entries = auth.rt.erasure_entries(Utc::now()).await?;
    Ok(Json(json!({
        "purge_days": auth.rt.erasure_purge_days(),
        "erasures": entries.iter().map(|e| json!({
            "commit": e.commit.to_string(),
            "kind": e.kind,
            "sources": e.sources,
            "subject": e.subject,
            "purge": purge_json(Some(&e.purge)),
        })).collect::<Vec<_>>(),
    })))
}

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
    let purge = purge_of(&auth, &[id], &[]).await?;
    Ok(Json(json!({
        "source": id,
        "already_erased": erasure.already_erased,
        "retracted_claims": erasure.retracted_claims,
        "purge": purge,
        "purge_days": auth.rt.erasure_purge_days(),
    })))
}

/// `POST /v1/people/{id}/erase`: erases every source the person authored. Admin
/// (`Action::Erase`).
///
/// `slack_replies: {deleted, pending, failed}` (spec 0077) is the bot's replies in Slack to the
/// person's questions: `deleted` were removed with `chat.delete` in this call (or were already
/// gone); `pending` were refused (rate limit, missing scope, network) and stay recorded, by
/// channel and message id only, to be retried by the next erase call, by
/// `POST /v1/admin/slack/replies/retry` and by the host's timer; `failed` were refused five
/// times and stay recorded until an admin retries. Nothing counted `deleted` is still in
/// Slack. Without Slack configured, recorded replies cannot be deleted and count `pending`.
/// The person's own messages in Slack are theirs to delete: the bot cannot, and they remain.
pub async fn erase_person(
    State(state): State<ApiState>,
    axum::Extension(extras): axum::Extension<std::sync::Arc<crate::ApiExtras>>,
    auth: Authed,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let person: PersonId = parse_id(&id)?;
    // Spec 0196: the operator's break-glass identity (the dev token's admin) cannot be erased
    // here: every credential of it would be refused and nothing could restore it.
    let target = crate::Identity {
        tenant: auth.identity.tenant,
        person,
    };
    if state.auth.is_break_glass(&target) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "break_glass_identity",
            "this person holds the operator's dev token and cannot be erased here",
        ));
    }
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
    let now = Utc::now();
    let erasure = auth.rt.erase_person(&ctx, person, now).await?;
    // Spec 0196: the marker is committed; end the sessions and tokens this process holds for
    // them. Other processes' sessions are refused by the check in `Authed` on their next
    // request, so nothing waits on this call.
    let revoked = state.auth.revoke(&target).await?;
    // Spec 0220: their name and address on in-app developer change requests are blanked.
    crate::dev::erase_requester(&extras.dev, auth.identity.tenant, person)
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "dev_requests_unavailable",
                "their developer requests could not be cleared; run the erasure again",
            )
        })?;
    // What the person typed themselves (spec 0069): their Slack conversation turns and their
    // chat turns, titles, thread summaries and memories. Each is blanked in a commit with an
    // erasure mark; the purge then rewrites the older versions.
    let slack = ko_slack::erase_person(&auth.rt, &ctx, person, now)
        .await
        .map_err(slack_error)?;
    let slack_replies = match &extras.slack {
        Some(surface) => surface
            .erase_replies(&auth.rt, &ctx, person, now)
            .await
            .map_err(slack_error)?,
        None => ko_slack::SlackReplies {
            pending: ko_slack::recorded_replies(&auth.rt, &ctx, person)
                .await
                .map_err(slack_error)?,
            ..ko_slack::SlackReplies::default()
        },
    };
    let chat = auth.rt.chat.erase_person_text(&ctx, person, now).await?;
    // The rest of what they wrote (spec 0072): capture proposals, feedback comments, skill
    // runs, the notes they typed on conflicts and the interviewer's side of their interviews.
    let records = auth.rt.chat.erase_person_records(&ctx, person, now).await?;
    let runs = auth.rt.skills.erase_person_runs(&ctx, person, now).await?;
    let notes = auth
        .rt
        .conflicts
        .erase_person_notes(&ctx, person, now)
        .await?;
    let interviews =
        ko_interview::erase_person_interviews(&auth.rt.graph, &ctx, person, now).await?;
    // Their customisation (spec 0100): personal items and choices are deleted, items others
    // use lose the author; one commit with an erasure mark, so the purge reaches old versions.
    let custom = crate::custom::erase_person(&auth.rt, &ctx, person)
        .await
        .map_err(ApiError::from)?;
    // Their authorship of document versions (spec 0205): the author and note of each version
    // they wrote are blanked in one marked commit, so the purge reaches older stored versions.
    let authorship = match auth.rt.files() {
        Ok(files) => files
            .erase_person_authorship(&auth.rt.system_ctx(), person, now)
            .await
            .map_err(ApiError::from)?,
        Err(_) => None,
    };
    let mut commits = erasure.commits.clone();
    commits.extend(authorship.iter().cloned());
    commits.extend(custom.commit.iter().cloned());
    commits.extend(slack.commit.iter().cloned());
    commits.extend(chat.commits.iter().cloned());
    commits.extend(records.commit.iter().cloned());
    commits.extend(runs.commit.iter().cloned());
    commits.extend(notes.commit.iter().cloned());
    commits.extend(interviews.commit.iter().cloned());
    if custom.commit.is_some()
        || authorship.is_some()
        || slack.commit.is_some()
        || !chat.commits.is_empty()
        || records.commit.is_some()
        || runs.commit.is_some()
        || notes.commit.is_some()
        || interviews.commit.is_some()
    {
        state
            .runtime
            .queue()
            .enqueue(Job::PurgeErased {
                tenant: auth.rt.tenant.id,
            })
            .await
            .map_err(|e| ApiError::from(ko_worker::RuntimeError::from(e)))?;
    }
    audit::record(
        &auth,
        "erase_person",
        json!({
            "person": person,
            "sources_erased": erasure.sources_erased.len(),
            "already_erased": erasure.already_erased,
            "sessions_revoked": revoked.sessions,
            "tokens_revoked": revoked.tokens,
            "slack_turns": slack.turns,
            "slack_replies": replies_json(&slack_replies),
            "chat_turns": chat.turns.len(),
            "capture_proposals": records.capture_proposals.len(),
            "feedback": records.feedback.len(),
            "skill_runs": runs.runs.len(),
            "resolution_notes": notes.conflicts.len(),
            "interview_turns": interviews.turns,
            "custom_items": custom.personal_items,
            "custom_unattributed": custom.unattributed,
            "custom_choices": custom.choices,
        }),
    )
    .await?;
    settle(&state).await;
    let mut done: Vec<SourceId> = erasure.sources_erased.clone();
    done.extend(erasure.already_erased_sources.iter().copied());
    let purge = purge_of(&auth, &done, &commits).await?;
    Ok(Json(json!({
        "person": person,
        "sources_erased": erasure.sources_erased,
        "already_erased": erasure.already_erased,
        "retracted_claims": erasure.retracted_claims,
        "purge": purge,
        "purge_days": auth.rt.erasure_purge_days(),
        "slack_turns": slack.turns,
        "slack_replies": replies_json(&slack_replies),
        "chat_turns": chat.turns.len(),
        "capture_proposals": records.capture_proposals.len(),
        "feedback": records.feedback.len(),
        "skill_runs": runs.runs.len(),
        "resolution_notes": notes.conflicts.len(),
        "interview_turns": interviews.turns,
        "custom_items": custom.personal_items,
        "custom_unattributed": custom.unattributed,
        "custom_choices": custom.choices,
    })))
}

/// `{deleted, pending, failed}` of [`ko_slack::SlackReplies`].
pub(crate) fn replies_json(r: &ko_slack::SlackReplies) -> Value {
    json!({ "deleted": r.deleted, "pending": r.pending, "failed": r.failed })
}

pub(crate) fn slack_error(e: ko_slack::SlackEraseError) -> ApiError {
    match e {
        ko_slack::SlackEraseError::Graph(g) => g.into(),
        ko_slack::SlackEraseError::Store(s) => s.into(),
        ko_slack::SlackEraseError::Policy(p) => p.into(),
        ko_slack::SlackEraseError::Malformed => ApiError::internal(),
    }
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

/// `GET /v1/admin/queue` (admin): how much of the tenant's follow-up work is waiting, and what
/// was dead-lettered (spec 0106). `unfinished` is jobs waiting or being worked (the queue does
/// not say which); `dead` is jobs that failed for good and need an operator. Each comes with
/// the count of each job kind (`ingest`, `extract_file`, ...): fixed words, never a job's
/// content or its error text. Only this tenant's jobs are counted.
pub async fn queue_status(State(state): State<ApiState>, auth: Authed) -> ApiResult<Json<Value>> {
    require_admin(&auth).await?;
    let tenant = auth.rt.tenant.id;
    let queue = state.runtime.queue();
    let kinds = |jobs: Vec<&ko_worker::Job>| {
        let mut by_kind: std::collections::BTreeMap<&'static str, u64> = Default::default();
        for job in &jobs {
            *by_kind.entry(job.kind()).or_default() += 1;
        }
        (jobs.len(), json!(by_kind))
    };
    let unfinished = queue.unfinished().await;
    let (waiting, waiting_kinds) = kinds(
        unfinished
            .iter()
            .filter(|j| j.job.tenant() == tenant)
            .map(|j| &j.job)
            .collect(),
    );
    let dead = queue.dead().await;
    let (dead_count, dead_kinds) = kinds(
        dead.iter()
            .filter(|(j, _)| j.job.tenant() == tenant)
            .map(|(j, _)| &j.job)
            .collect(),
    );
    Ok(Json(json!({
        "unfinished": waiting,
        "unfinished_kinds": waiting_kinds,
        "dead": dead_count,
        "dead_kinds": dead_kinds,
    })))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use chrono::{Duration, TimeZone};
    use ko_worker::PurgeState;

    fn info(blocked: Option<ko_store::PurgeBlock>) -> PurgeInfo {
        let at = Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap();
        PurgeInfo {
            state: PurgeState::Pending,
            erased_at: at,
            purged_at: None,
            due_at: at + Duration::days(30),
            reason: None,
            blocked,
        }
    }

    #[test]
    fn the_purge_object_names_a_blocked_purge_and_only_then() {
        let blocked = purge_json(Some(&info(Some(
            ko_store::PurgeBlock::StorageCannotPurgeSafely,
        ))));
        assert_eq!(blocked["blocked"], "storage_cannot_purge_safely");
        assert_eq!(blocked["state"], "pending");
        let plain = purge_json(Some(&info(None)));
        assert!(plain.as_object().unwrap().get("blocked").is_none());
    }
}
