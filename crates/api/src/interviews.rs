//! Interview listing and voice turns (spec 0048).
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
use ko_interview::{AutonomyPolicy, Sessions};
use ko_kernel::{Interview, InterviewId, InterviewStatus, KernelType, Person};
use ko_models::ModelError;
use ko_policy::{Action, Resource};
use ko_store::Ref;
use ko_voice::{MAX_AUDIO_BYTES, SUPPORTED_MIME, VoiceError, VoiceSessions};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::ApiState;
use crate::auth::Authed;
use crate::error::ApiError;
use crate::quota::{self, Use};
use crate::routes::settle;
use crate::views::parse_id;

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
        let name = match view.record::<Person>(iv.interviewee.into()).await? {
            Some(p) => Some(p.get().value.display_name.clone()),
            None => None,
        };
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
    rows.sort_by(|a, b| b.0.cmp(&a.0));
    Ok(Json(json!({
        "interviews": rows.into_iter().map(|(_, r)| r).collect::<Vec<_>>(),
    })))
}

#[derive(Deserialize)]
pub struct VoiceParams {
    #[serde(default)]
    confidential: bool,
}

fn base_mime(raw: &str) -> String {
    raw.split(';').next().unwrap_or("").trim().to_ascii_lowercase()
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
        format!("the recording is larger than {} MB", MAX_AUDIO_BYTES / (1024 * 1024)),
    )
}

fn unsupported() -> ApiError {
    ApiError::new(
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "unsupported_audio",
        "this audio type is not supported",
    )
}

/// `POST /v1/interviews/{id}/voice?confidential=`: one voice turn. The body is the recording
/// itself (`Content-Type: audio/...`, at most 25 MB). The reply carries the transcript (so the
/// person can review what was heard), the interviewer's next message, and, when the server has
/// a text-to-speech provider, that message as base64 audio. Only the interviewee may do this.
pub async fn voice(
    State(state): State<ApiState>,
    auth: Authed,
    axum::Extension(extras): axum::Extension<std::sync::Arc<crate::ApiExtras>>,
    Path(id): Path<String>,
    Query(params): Query<VoiceParams>,
    request: Request<Body>,
) -> ApiResult<Json<Value>> {
    let id: InterviewId = parse_id(&id)?;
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
    // 4. The workspace's limits, then whether speech is configured at all.
    quota::enforce(&state, &extras, &auth, Use::ModelCall).await?;
    if auth.rt.models.stt.is_none() {
        return Err(no_speech());
    }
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

    let sessions = Sessions::new(
        auth.rt.graph.clone(),
        auth.rt.models.chat.clone(),
        AutonomyPolicy::default(),
    );
    let voice = VoiceSessions::new(sessions, auth.rt.models.clone())
        .and_then(|v| v.with_regulated(auth.rt.tenant.regulated))
        .map_err(voice_error)?;
    let turn = voice
        .reply(
            &ctx,
            id,
            &audio,
            &mime,
            params.confidential,
            Utc::now(),
        )
        .await
        .map_err(voice_error)?;
    drop(audio);
    settle(&state).await;
    let audio_b64 = turn
        .interviewer_audio
        .as_ref()
        .map(|a| base64::engine::general_purpose::STANDARD.encode(a));
    Ok(Json(json!({
        "transcript": { "text": turn.transcript.text, "language": turn.transcript.language },
        "interviewer": turn.interviewer_text,
        "audio": audio_b64,
        "audio_mime": turn.audio_mime,
        "done": turn.done,
    })))
}
