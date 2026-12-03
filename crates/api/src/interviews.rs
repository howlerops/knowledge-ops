//! Interview listing, reading, replies, completion and voice turns (specs 0048, 0062).
//!
//! `reply` and `complete` store what the person said and queue the work (ADR 0013): they
//! answer 202 with the interview and a `work` object, or 200 once nothing is left to do.
//! `?wait=seconds` (at most 25) holds the request until the work settles or the time passes.
//!
//! The voice route is ordered for safety: every check that needs no speech provider runs
//! first (who the caller is, the interview's state, the audio's type and size, the quota),
//! so a refused request never sends a byte to a provider. Audio is read into memory for the
//! duration of the call and dropped; only the transcript is stored, by `Sessions::reply`.

use axum::Json;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Query, Request, State};
use axum::http::{StatusCode, header};
use base64::Engine as _;
use chrono::Utc;
use ko_kernel::{Interview, InterviewId, InterviewStatus, KernelType, Person};
use ko_models::ModelError;
use ko_policy::{Action, Resource};
use ko_store::Ref;
use ko_voice::{MAX_AUDIO_BYTES, SUPPORTED_MIME, VoiceError};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::ApiState;
use crate::auth::{ApiJson, ApiQuery, Authed};
use crate::error::ApiError;
use crate::quota::{self, Use};
use crate::routes::{default_language, spawn_worker};
use crate::views::parse_id;
use ko_worker::{InterviewWork, WorkState};

type ApiResult<T> = Result<T, ApiError>;

/// The interviewer's latest message in an interview node's transcript.
fn last_interviewer(props: &std::collections::BTreeMap<String, Value>) -> Option<String> {
    props
        .get("transcript")?
        .as_array()?
        .iter()
        .rev()
        .find(|e| e.get("speaker").and_then(Value::as_str) == Some("interviewer"))
        .and_then(|e| e.get("text"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn replies(props: &std::collections::BTreeMap<String, Value>) -> usize {
    props
        .get("transcript")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter(|e| e.get("speaker").and_then(Value::as_str) == Some("interviewee"))
                .count()
        })
        .unwrap_or(0)
}

/// `GET /v1/interviews`: the caller's own interviews with their state, so one can be resumed.
/// Admins see everyone's (without what was said). Newest first.
pub async fn list(auth: Authed) -> ApiResult<Json<Value>> {
    let ctx = auth.ctx();
    let view = auth.rt.graph.view(&ctx, &Ref::main()).await?;
    let admin = auth
        .rt
        .graph
        .authorizer()
        .authorize(
            view.principal(),
            Action::Admin,
            &Resource::of_type("Interview"),
            (),
        )
        .is_ok();
    let me = auth.identity.person;
    let mut rows: Vec<(chrono::DateTime<Utc>, Value)> = Vec::new();
    for node in view
        .nodes_of_type(&ko_kernel::TypeName::new(Interview::TYPE))
        .await?
    {
        let node = node.into_inner();
        let Ok(record) = ko_kernel::Record::<Interview>::from_node(&node) else {
            continue;
        };
        let iv = record.value;
        let own = iv.interviewee == me;
        if !own && !admin {
            continue;
        }
        let name = view
            .record::<Person>(iv.interviewee.into())
            .await?
            .map(|p| p.get().value.display_name.clone());
        let mut row = json!({
            "id": iv.id,
            "topic": iv.topic,
            "mode": iv.mode,
            "status": iv.status,
            "language": iv.language,
            "created_at": iv.created_at,
            "interviewee": iv.interviewee,
            "interviewee_name": name,
            "own": own,
            // `Scheduled` is started; `Active` is resumed.
            "resumable": own && matches!(iv.status, InterviewStatus::Active | InterviewStatus::Scheduled),
        });
        if own {
            row["replies"] = json!(replies(&node.props));
            row["last_interviewer"] = json!(last_interviewer(&node.props));
        }
        rows.push((iv.created_at, row));
    }
    rows.sort_by_key(|a| std::cmp::Reverse(a.0));
    Ok(Json(json!({
        "interviews": rows.into_iter().map(|(_, r)| r).collect::<Vec<_>>(),
    })))
}

#[derive(Deserialize)]
pub struct VoiceParams {
    #[serde(default)]
    confidential: bool,
    #[serde(default)]
    wait: Option<f64>,
}

fn base_mime(raw: &str) -> String {
    raw.split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

fn voice_error(e: VoiceError) -> ApiError {
    match e {
        VoiceError::Interview(i) => i.into(),
        VoiceError::Model(ModelError::NotPermitted(_)) => ApiError::new(
            StatusCode::FORBIDDEN,
            "not_permitted_in_regulated_mode",
            "the speech provider of this server is not allowed for a regulated workspace",
        ),
        VoiceError::Model(m) => {
            tracing::error!(error = %m, "speech provider error");
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "speech_unavailable",
                "the speech provider failed",
            )
        }
        VoiceError::ConsentRequired => ApiError::new(
            StatusCode::BAD_REQUEST,
            "consent_required",
            "consent to recording is required for voice interviews",
        ),
        VoiceError::NoSpeechToText => no_speech(),
        VoiceError::NothingHeard => ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "nothing_heard",
            "nothing was heard in the recording",
        ),
        VoiceError::AudioTooLarge { .. } => too_large(),
        VoiceError::UnsupportedMime(_) => unsupported(),
    }
}

fn no_speech() -> ApiError {
    ApiError::new(
        StatusCode::NOT_IMPLEMENTED,
        "voice_unavailable",
        "this server has no speech-to-text provider configured",
    )
}

fn too_large() -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        "audio_too_large",
        format!(
            "the recording is larger than {} MB",
            MAX_AUDIO_BYTES / (1024 * 1024)
        ),
    )
}

fn unsupported() -> ApiError {
    ApiError::new(
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "unsupported_audio",
        "this audio type is not supported",
    )
}

/// `POST /v1/interviews/{id}/voice?confidential=&wait=`: one voice turn. The body is the
/// recording itself (`Content-Type: audio/...`, at most 25 MB). Only the interviewee may do
/// this. Transcribing stays in the request (it is the person's own words being stored); what
/// follows is the same interview work as a text reply (spec 0065, ADR 0013): the transcript is
/// stored as the reply, the interviewer's answer is queued, and the response is the interview
/// with its `work` (202 while work is queued, 200 when done), `?wait=` holding it like the
/// text route. The body is the text route's plus `transcript` (what was heard, so the person
/// can review it), `conversation` (the interview's lines, the text routes' `transcript`), and
/// `audio` / `audio_mime`: the interviewer's message spoken, only when the
/// server has a text-to-speech provider and the message is already there (that is, the work
/// was done within `wait`); otherwise null, and the message is read from the interview.
pub async fn voice(
    State(state): State<ApiState>,
    auth: Authed,
    axum::Extension(extras): axum::Extension<std::sync::Arc<crate::ApiExtras>>,
    Path(id): Path<String>,
    Query(params): Query<VoiceParams>,
    request: Request<Body>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let id: InterviewId = parse_id(&id)?;
    let wait = wait_of(&WaitParams { wait: params.wait })?;
    let ctx = auth.ctx();

    // 1. Who: only the interviewee. Anyone else sees a missing interview.
    let view = auth.rt.graph.view(&ctx, &Ref::main()).await?;
    let node = view
        .node(id.into())
        .await?
        .filter(|n| n.ty.as_str() == Interview::TYPE)
        .ok_or_else(ApiError::not_found)?;
    let interview = ko_kernel::Record::<Interview>::from_node(node.get())
        .map_err(|_| ApiError::internal())?
        .value;
    if interview.interviewee != auth.identity.person {
        return Err(ApiError::not_found());
    }
    // 2. The session must be open.
    if interview.status != InterviewStatus::Active {
        return Err(ApiError::conflict(
            "wrong_status",
            "the interview is not in a status that allows this",
        ));
    }
    // 3. The audio's type, and its size as far as the request says (checked again on the
    //    bytes that were actually read).
    let mime = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
        .unwrap_or_default();
    if !SUPPORTED_MIME.contains(&base_mime(&mime).as_str()) {
        return Err(unsupported());
    }
    let declared = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok());
    if declared.is_some_and(|n| n > MAX_AUDIO_BYTES) {
        return Err(too_large());
    }
    // 4. The workspace's limits, then whether speech is configured at all, and whether this
    //    workspace may use the providers it has.
    quota::enforce(&state, &extras, &auth, Use::ModelCall).await?;
    let Some(stt) = auth.rt.models.stt.clone() else {
        return Err(no_speech());
    };
    auth.rt
        .models
        .validate(auth.rt.tenant.regulated)
        .map_err(|e| voice_error(VoiceError::Model(e)))?;
    // Only now is the body read (still bounded), and then handed to the provider.
    let audio = to_bytes(request.into_body(), MAX_AUDIO_BYTES)
        .await
        .map_err(|_| too_large())?;
    if audio.is_empty() {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "nothing_heard",
            "nothing was heard in the recording",
        ));
    }
    let mut transcript = stt
        .transcribe(&audio, &mime, None)
        .await
        .map_err(|e| voice_error(VoiceError::Model(e)))?;
    drop(audio);
    transcript.text = transcript.text.trim().to_owned();
    if transcript.text.is_empty() {
        return Err(voice_error(VoiceError::NothingHeard));
    }
    if transcript.text.len() > MAX_TEXT_BYTES {
        return Err(ApiError::bad_request("the transcript is too long"));
    }

    // Everything after the transcript is the text route's work: store it, queue the answer.
    let changes = state.runtime.interview_changes();
    let work = auth
        .rt
        .queue_interview_reply(
            &ctx,
            id,
            &transcript.text,
            &transcript.language,
            params.confidential,
            Utc::now(),
        )
        .await?;
    spawn_worker(&state);
    let work = wait_for(&auth, id, changes, wait, work).await?;
    let (status, Json(mut body)) = answer(&auth, id, work).await?;
    // `transcript` keeps its voice meaning (what was heard, an object); the interview's own
    // lines, which the text routes call `transcript`, are `conversation` here.
    body["conversation"] = body["transcript"].take();
    body["transcript"] = json!({ "text": transcript.text, "language": transcript.language });
    body["audio"] = Value::Null;
    body["audio_mime"] = Value::Null;
    if status == StatusCode::OK
        && let (Some(tts), Some(text)) = (auth.rt.models.tts.clone(), body["interviewer"].as_str())
    {
        // Best effort: the turn is whole without it.
        match tts.synthesize(text, &transcript.language).await {
            Ok(spoken) => {
                body["audio"] = json!(base64::engine::general_purpose::STANDARD.encode(spoken));
                body["audio_mime"] = json!(ko_models::TTS_AUDIO_MIME);
            }
            Err(e) => tracing::warn!(error = %e, "speech synthesis failed; returning text only"),
        }
    }
    Ok((status, Json(body)))
}

// ---------------------------------------------------------------- reading and queued work

/// The longest `?wait=` a request may ask for, in seconds.
const MAX_WAIT_SECONDS: f64 = 25.0;
const MAX_TEXT_BYTES: usize = 64 * 1024;

#[derive(Deserialize, Default)]
pub struct WaitParams {
    wait: Option<f64>,
}

fn wait_of(params: &WaitParams) -> ApiResult<Option<std::time::Duration>> {
    match params.wait {
        None => Ok(None),
        Some(w) if w.is_finite() && w >= 0.0 => Ok(Some(std::time::Duration::from_secs_f64(
            w.min(MAX_WAIT_SECONDS),
        ))),
        Some(_) => Err(ApiError::bad_request(
            "wait must be a number of seconds, from 0 to 25",
        )),
    }
}

fn work_json(work: &InterviewWork) -> Value {
    json!({ "state": work.state.as_str(), "pending": work.pending, "error": work.error })
}

/// Holds the request until the work has settled (done or failed) or `wait` has passed.
/// `changes` was subscribed before the work was queued, so no end of a job is missed.
async fn wait_for(
    auth: &Authed,
    id: InterviewId,
    mut changes: tokio::sync::watch::Receiver<u64>,
    wait: Option<std::time::Duration>,
    mut work: InterviewWork,
) -> ApiResult<InterviewWork> {
    let Some(wait) = wait else {
        return Ok(work);
    };
    let deadline = tokio::time::Instant::now() + wait;
    while !work.settled() {
        match tokio::time::timeout_at(deadline, changes.changed()).await {
            Ok(Ok(())) => work = auth.rt.interview_work(&auth.ctx(), id).await?,
            _ => break,
        }
    }
    Ok(work)
}

/// The interview as its interviewee sees it: the transcript so far, the interviewer's latest
/// message and the work. `show_latest` false leaves `interviewer` null (a 202 does not yet
/// carry the answer to the reply that was just posted).
async fn interview_json(
    auth: &Authed,
    id: InterviewId,
    work: &InterviewWork,
    show_latest: bool,
) -> ApiResult<Value> {
    let ctx = auth.ctx();
    let view = auth.rt.graph.view(&ctx, &Ref::main()).await?;
    let node = view
        .node(id.into())
        .await?
        .filter(|n| n.ty.as_str() == Interview::TYPE)
        .ok_or_else(ApiError::not_found)?
        .into_inner();
    let iv = ko_kernel::Record::<Interview>::from_node(&node)
        .map_err(|_| ApiError::internal())?
        .value;
    let mut transcript = Vec::new();
    let mut latest: Option<(String, bool)> = None;
    for entry in node
        .props
        .get("transcript")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match entry.get("speaker").and_then(Value::as_str) {
            Some("interviewer") => {
                let text = entry.get("text").and_then(Value::as_str).unwrap_or("");
                let done = entry.get("done").and_then(Value::as_bool) == Some(true);
                latest = Some((text.to_owned(), done));
                transcript.push(json!({ "speaker": "interviewer", "text": text }));
            }
            Some("interviewee") => {
                let source = entry
                    .get("source")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<ko_kernel::SourceId>().ok());
                let text = match source {
                    Some(source) => match view.node(source.into()).await? {
                        Some(n) => match ko_kernel::Record::<ko_kernel::Source>::from_node(&n) {
                            Ok(r) => match r.value.content {
                                ko_kernel::SourceContent::Inline { text, .. } => Some(text),
                                _ => None,
                            },
                            Err(_) => None,
                        },
                        None => None,
                    },
                    None => None,
                };
                transcript.push(json!({ "speaker": "interviewee", "text": text }));
            }
            _ => {}
        }
    }
    let (message, done) = match (&latest, show_latest) {
        (Some((text, done)), true) => (json!(text), *done),
        _ => (Value::Null, false),
    };
    // The person asked to finish and the finish is not done yet.
    let finishing = work.state != WorkState::Done
        && node
            .props
            .get("work")
            .and_then(|w| w.get("complete"))
            .and_then(Value::as_bool)
            == Some(true);
    Ok(json!({
        "id": iv.id,
        "topic": iv.topic,
        "mode": iv.mode,
        "status": iv.status,
        "language": iv.language,
        "created_at": iv.created_at,
        "replies": replies(&node.props),
        "transcript": transcript,
        "interviewer": message,
        "done": done,
        "finishing": finishing,
        "work": work_json(work),
    }))
}

async fn answer(
    auth: &Authed,
    id: InterviewId,
    work: InterviewWork,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let done = work.state == WorkState::Done;
    let body = interview_json(auth, id, &work, done).await?;
    let status = if done {
        StatusCode::OK
    } else {
        StatusCode::ACCEPTED
    };
    Ok((status, Json(body)))
}

/// `GET /v1/interviews/{id}?wait=`: the interview, its transcript and its `work`. Only the
/// interviewee reads it (anyone else sees a missing interview). With `wait`, the request is
/// held until the work settles or the time passes; the status is 200 either way.
pub async fn get(
    State(state): State<ApiState>,
    auth: Authed,
    Path(id): Path<String>,
    ApiQuery(params): ApiQuery<WaitParams>,
) -> ApiResult<Json<Value>> {
    let id: InterviewId = parse_id(&id)?;
    let wait = wait_of(&params)?;
    let changes = state.runtime.interview_changes();
    let work = auth.rt.interview_work(&auth.ctx(), id).await?;
    let work = wait_for(&auth, id, changes, wait, work).await?;
    Ok(Json(interview_json(&auth, id, &work, true).await?))
}

#[derive(Deserialize)]
pub struct ReplyBody {
    text: String,
    #[serde(default = "default_language")]
    language: String,
    #[serde(default)]
    confidential: bool,
}

/// `POST /v1/interviews/{id}/reply?wait=`: stores the reply, queues the interviewer's answer
/// and returns. 202 with the interview and `work`; 200 when the answer is already there.
pub async fn reply(
    State(state): State<ApiState>,
    axum::Extension(extras): axum::Extension<std::sync::Arc<crate::ApiExtras>>,
    auth: Authed,
    Path(id): Path<String>,
    ApiQuery(params): ApiQuery<WaitParams>,
    ApiJson(body): ApiJson<ReplyBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let id: InterviewId = parse_id(&id)?;
    let wait = wait_of(&params)?;
    if body.text.trim().is_empty() {
        return Err(ApiError::bad_request("text must not be empty"));
    }
    if body.text.len() > MAX_TEXT_BYTES {
        return Err(ApiError::bad_request("text is too long"));
    }
    quota::enforce(&state, &extras, &auth, Use::ModelCall).await?;
    let changes = state.runtime.interview_changes();
    let work = auth
        .rt
        .queue_interview_reply(
            &auth.ctx(),
            id,
            &body.text,
            &body.language,
            body.confidential,
            Utc::now(),
        )
        .await?;
    spawn_worker(&state);
    let work = wait_for(&auth, id, changes, wait, work).await?;
    answer(&auth, id, work).await
}

/// `POST /v1/interviews/{id}/complete?wait=`: asks for the interview to be finished once
/// every reply has been answered, then completes it and ingests what was said. 202 with the
/// interview and `work`; 200 when all of it is done.
pub async fn complete(
    State(state): State<ApiState>,
    auth: Authed,
    Path(id): Path<String>,
    ApiQuery(params): ApiQuery<WaitParams>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let id: InterviewId = parse_id(&id)?;
    let wait = wait_of(&params)?;
    let changes = state.runtime.interview_changes();
    let work = auth
        .rt
        .queue_interview_complete(&auth.ctx(), id, Utc::now())
        .await?;
    spawn_worker(&state);
    let work = wait_for(&auth, id, changes, wait, work).await?;
    answer(&auth, id, work).await
}

/// `POST /v1/interviews/{id}/retry?wait=`: queues the interview's work again (after it
/// failed, or when it was never queued). Nothing owed: 200 and nothing queued.
pub async fn retry(
    State(state): State<ApiState>,
    auth: Authed,
    Path(id): Path<String>,
    ApiQuery(params): ApiQuery<WaitParams>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let id: InterviewId = parse_id(&id)?;
    let wait = wait_of(&params)?;
    let changes = state.runtime.interview_changes();
    let work = auth
        .rt
        .retry_interview_work(&auth.ctx(), id, Utc::now())
        .await?;
    if work.pending > 0 {
        spawn_worker(&state);
    }
    let work = wait_for(&auth, id, changes, wait, work).await?;
    answer(&auth, id, work).await
}
