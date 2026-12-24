//! API errors: one typed error with a status, a stable code and a safe message.
//!
//! Messages are fixed strings chosen here. The `Display` of a lower-layer error is only
//! logged (for 5xx), never sent: it may name ids, scopes or provider bodies.

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use ko_answer::AnswerError;
use ko_chat::ChatError;
use ko_conflict::ConflictError;
use ko_connectors::ConnectorError;
use ko_control::ControlError;
use ko_files::FilesError;
use ko_graph::GraphError;
use ko_interview::InterviewError;
use ko_ontology::OntologyError;
use ko_policy::PolicyError;
use ko_skills::SkillError;
use ko_store::StoreError;
use ko_vault::VaultError;
use ko_worker::RuntimeError;
use serde_json::{Value, json};

/// Body: `{ "error": string, "code": string }` (plus optional `details`).
#[derive(Debug, thiserror::Error)]
#[error("{status} {code}: {message}")]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
    pub details: Option<Value>,
}

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            details: None,
        }
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    pub fn unauthorized() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "missing or invalid bearer token",
        )
    }

    pub fn forbidden() -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", "not permitted")
    }

    pub fn not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", "not found")
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad_request", message)
    }

    pub fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, code, message)
    }

    /// The caller is a person `erase_person` erased: they cannot save (spec 0189).
    pub fn person_erased() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "person_erased",
            "this person was erased and cannot save anything",
        )
    }

    /// A write that would derive from a source that was erased (spec 0189).
    pub fn source_erased() -> Self {
        Self::conflict(
            "source_erased",
            "a source this depends on was erased, so nothing was saved",
        )
    }

    pub fn internal() -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "internal error",
        )
    }

    pub fn upstream() -> Self {
        Self::new(
            StatusCode::BAD_GATEWAY,
            "model_unavailable",
            "the model provider failed",
        )
    }

    /// The JSON body.
    pub fn body(&self) -> Value {
        let mut body = json!({ "error": self.message, "code": self.code });
        if let (Some(details), Some(map)) = (&self.details, body.as_object_mut()) {
            map.insert("details".to_owned(), details.clone());
        }
        body
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let unauthorized = self.status == StatusCode::UNAUTHORIZED;
        let mut response = (self.status, Json(self.body())).into_response();
        if unauthorized {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        response
    }
}

/// Logs the real cause of an unexpected failure and returns the generic 500.
fn internal(cause: &dyn std::fmt::Display) -> ApiError {
    tracing::error!(error = %cause, "internal error");
    ApiError::internal()
}

fn upstream(cause: &dyn std::fmt::Display) -> ApiError {
    tracing::error!(error = %cause, "model provider error");
    ApiError::upstream()
}

fn policy(e: &PolicyError) -> ApiError {
    match e {
        PolicyError::Denied(_) => ApiError::forbidden(),
        PolicyError::InvalidPolicy(_) => internal(e),
    }
}

fn store(e: &StoreError) -> ApiError {
    match e {
        StoreError::BranchNotFound(_) | StoreError::CommitNotFound(_) => ApiError::not_found(),
        StoreError::BranchExists(_) => ApiError::conflict("branch_exists", "branch already exists"),
        StoreError::HeadMoved { .. } => {
            ApiError::conflict("head_moved", "the branch changed; retry")
        }
        StoreError::ProtectedBranch(_) => {
            ApiError::conflict("protected_branch", "the branch is protected")
        }
        StoreError::EmptyCommit => ApiError::conflict("empty_change", "nothing to change"),
        StoreError::Kernel(_) => ApiError::bad_request("invalid request"),
        StoreError::GraphNotFound | StoreError::GraphExists | StoreError::DanglingEdge { .. } => {
            internal(e)
        }
        StoreError::Backend(_) => internal(e),
        StoreError::Unsupported => ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "unsupported",
            "this store does not support that operation",
        ),
    }
}

fn graph(e: &GraphError) -> ApiError {
    if e.is_person_erased() {
        return ApiError::person_erased();
    }
    match e {
        GraphError::Store(s) => store(s),
        GraphError::Policy(p) => policy(p),
        GraphError::Kernel(_) => ApiError::bad_request("invalid request"),
        GraphError::UnknownPerson(_) => ApiError::new(
            StatusCode::FORBIDDEN,
            "unknown_person",
            "the token does not belong to a person in this tenant",
        ),
        GraphError::BranchRequired(_) => ApiError::new(
            StatusCode::FORBIDDEN,
            "branch_required",
            "this change must be made on a branch and merged",
        ),
        GraphError::UnknownSource(_) | GraphError::UnknownScope(_) => ApiError::not_found(),
        GraphError::VaultMissing => ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "erasure_unavailable",
            "this server has no vault, so it cannot erase sources",
        ),
        // The seal or derivation under an erased source (spec 0187, `is_source_erased`).
        GraphError::Vault(VaultError::Shredded) => ApiError::source_erased(),
        GraphError::UnknownRole(_) | GraphError::NotSystem | GraphError::Vault(_) => internal(e),
    }
}

fn interview(e: &InterviewError) -> ApiError {
    match e {
        InterviewError::Graph(g) => graph(g),
        InterviewError::Store(s) => store(s),
        InterviewError::Model(m) => upstream(m),
        InterviewError::Ontology(o) => ontology(o),
        InterviewError::Kernel(_) => ApiError::bad_request("invalid request"),
        InterviewError::Policy(p) => policy(p),
        // Someone else's interview is indistinguishable from a missing one.
        InterviewError::UnknownInterview(_) | InterviewError::NotInterviewee => {
            ApiError::not_found()
        }
        InterviewError::UnknownQuestion(_) => ApiError::not_found(),
        InterviewError::WrongStatus { .. } => ApiError::conflict(
            "wrong_status",
            "the interview is not in a status that allows this",
        ),
        InterviewError::ConsentRequired => ApiError::new(
            StatusCode::BAD_REQUEST,
            "consent_required",
            "consent to recording is required for voice interviews",
        ),
        InterviewError::RateLimited => ApiError::conflict(
            "rate_limited",
            "the weekly invitation limit has been reached",
        ),
    }
}

fn conflict(e: &ConflictError) -> ApiError {
    match e {
        ConflictError::Graph(g) => graph(g),
        ConflictError::Store(s) => store(s),
        ConflictError::Model(m) => upstream(m),
        ConflictError::Kernel(_) => ApiError::bad_request("invalid request"),
        ConflictError::UnknownConflict(_) => ApiError::not_found(),
        ConflictError::NotInConflict(_) => {
            ApiError::bad_request("the winner is not one of the conflicting claims")
        }
        ConflictError::AlreadyResolved(_) => {
            ApiError::conflict("already_resolved", "the conflict is already resolved")
        }
        ConflictError::NotOwner => ApiError::forbidden(),
    }
}

fn ontology(e: &OntologyError) -> ApiError {
    match e {
        OntologyError::Store(s) => store(s),
        OntologyError::Model(m) => upstream(m),
        // The issues describe the model's own proposal, not tenant data.
        OntologyError::Invalid(_) => ApiError::bad_request(format!("{e}")),
        OntologyError::Kernel(_) => ApiError::bad_request("invalid request"),
        OntologyError::BadSlug(_) => ApiError::bad_request("bad slug"),
    }
}

fn answer(e: &AnswerError) -> ApiError {
    match e {
        AnswerError::Graph(g) => graph(g),
        AnswerError::Store(s) => store(s),
        AnswerError::Model(m) => upstream(m),
        AnswerError::Ontology(o) => ontology(o),
        AnswerError::EmptyQuestion => ApiError::bad_request("the question is empty"),
        AnswerError::Pack(_) | AnswerError::Kernel(_) => internal(e),
    }
}

fn chat(e: &ChatError) -> ApiError {
    match e {
        ChatError::Graph(g) => graph(g),
        ChatError::Store(s) => store(s),
        ChatError::Model(m) => upstream(m),
        ChatError::Answer(a) => answer(a),
        ChatError::Kernel(_) => ApiError::bad_request("invalid request"),
        ChatError::Policy(p) => policy(p),
        // To anyone outside a thread, it does not exist.
        ChatError::UnknownThread(_)
        | ChatError::UnknownTurn(_)
        | ChatError::UnknownMemory(_)
        | ChatError::UnknownProposal(_)
        | ChatError::UnknownPerson(_) => ApiError::not_found(),
        ChatError::NotOwner => ApiError::new(
            StatusCode::FORBIDDEN,
            "not_owner",
            "only the owner of the thread may do that",
        ),
        ChatError::ReadOnly => ApiError::new(
            StatusCode::FORBIDDEN,
            "read_only",
            "viewers may read this thread but not act in it",
        ),
        ChatError::NotAPerson | ChatError::NotAllowed => ApiError::forbidden(),
        ChatError::NotCited(_) => ApiError::bad_request("that claim is not cited by this answer"),
        ChatError::AlreadyDecided(_) => {
            ApiError::conflict("already_decided", "this offer was already decided")
        }
        ChatError::OwnerImmutable => ApiError::conflict(
            "owner_immutable",
            "the owner cannot be removed, demoted or added as another role",
        ),
        ChatError::EmptyMessage => ApiError::bad_request("the message is empty"),
        ChatError::TextTooLong(n) => {
            ApiError::bad_request(format!("the text is longer than {n} characters"))
        }
        ChatError::NothingToCarry => ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "nothing_to_carry",
            "there is no turn you can read to carry into a new chat",
        ),
        // The asker stopped the answer (spec 0229); the run's stream says `stopped` instead.
        ChatError::Stopped => {
            ApiError::conflict("stopped", "the answer was stopped and nothing was saved")
        }
        // Spec 0231: a side chat has its parent's audience.
        ChatError::SideFollowsParent => ApiError::conflict(
            "side_follows_parent",
            "a side chat is shared with its main chat; share the main chat instead",
        ),
        ChatError::NotASide => ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "not_a_side",
            "this conversation is not a side chat",
        ),
        ChatError::NothingToBring => ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "nothing_to_bring",
            "there is no turn you can read to bring back",
        ),
    }
}

fn control(e: &ControlError) -> ApiError {
    match e {
        ControlError::TenantNotActive(_) => ApiError::new(
            StatusCode::FORBIDDEN,
            "tenant_inactive",
            "the tenant is not active",
        ),
        ControlError::Model(m) => upstream(m),
        _ => internal(e),
    }
}

fn skill(e: &SkillError) -> ApiError {
    match e {
        SkillError::Graph(g) => graph(g),
        SkillError::Store(s) => store(s),
        SkillError::Model(m) => upstream(m),
        SkillError::Answer(a) => answer(a),
        SkillError::Conflict(c) => conflict(c),
        SkillError::Interview(i) => interview(i),
        SkillError::Policy(p) => policy(p),
        SkillError::Kernel(_) => ApiError::bad_request("invalid request"),
        // The issues describe the caller's own definition, not tenant data.
        SkillError::Invalid(issues) => {
            let list: Vec<String> = issues.iter().map(ToString::to_string).collect();
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_skill",
                "the skill definition is invalid",
            )
            .with_details(json!({ "issues": list }))
        }
        SkillError::UnknownSkill(_) => ApiError::not_found(),
        SkillError::Disabled(_) => ApiError::conflict("skill_disabled", "the skill is disabled"),
        SkillError::NotInAudience(_) => ApiError::new(
            StatusCode::FORBIDDEN,
            "not_in_audience",
            "you are not in this skill's audience",
        ),
    }
}

/// Connector failures never reach a response body: they can quote provider replies.
fn connector(e: &ConnectorError) -> ApiError {
    tracing::error!(error = %e, "connector error");
    ApiError::new(
        StatusCode::BAD_GATEWAY,
        "connector_failed",
        "the connector failed",
    )
}

fn no_vault() -> ApiError {
    ApiError::new(
        StatusCode::NOT_IMPLEMENTED,
        "files_unavailable",
        "this server has no vault, so it cannot store files",
    )
}

/// File errors never carry a file name or content, but the messages here are fixed anyway.
/// An item the caller may not read, one that was erased and one that never existed are all
/// the same 404.
fn files(e: &FilesError) -> ApiError {
    match e {
        FilesError::Graph(g) => graph(g),
        FilesError::Store(s) => store(s),
        FilesError::Policy(p) => policy(p),
        FilesError::Model(m) => upstream(m),
        FilesError::Kernel(_) => ApiError::bad_request("invalid request"),
        FilesError::Vault(VaultError::Shredded) => ApiError::source_erased(),
        FilesError::Vault(_) | FilesError::Corrupt(_) => internal(e),
        FilesError::UnknownItem(_) | FilesError::BadTarget => ApiError::not_found(),
        FilesError::BadPlacement => ApiError::new(
            StatusCode::NOT_FOUND,
            "unknown_place",
            "that place does not exist, or you may not put files there",
        ),
        FilesError::NotAPerson => ApiError::forbidden(),
        FilesError::NotUploader => ApiError::new(
            StatusCode::FORBIDDEN,
            "not_uploader",
            "only the person who added the file, or an admin, can do that",
        ),
        FilesError::Empty => {
            ApiError::new(StatusCode::BAD_REQUEST, "empty_file", "the file is empty")
        }
        FilesError::TooLarge { limit, .. } => too_large_file(*limit),
        FilesError::ReadOnly => ApiError::new(
            StatusCode::FORBIDDEN,
            "read_only",
            "viewers may read this conversation but not add files to it",
        ),
        FilesError::NotCleared(_) => ApiError::new(
            StatusCode::FORBIDDEN,
            "not_cleared",
            "you are not cleared to remove that label",
        ),
        FilesError::LabelNotHeld(_) => ApiError::new(
            StatusCode::FORBIDDEN,
            "label_not_held",
            "you are not cleared for that label, so you cannot put it on a file (the file would be hidden from you too); ask someone who is cleared, such as a lead or an admin",
        ),
        FilesError::EntryLabels => ApiError::conflict(
            "entry_labels",
            "a shared entry is for the whole workspace and cannot have labels",
        ),
        FilesError::NotWider(_) => ApiError::conflict(
            "not_wider",
            "sharing can only widen who sees a file; it is already visible to that audience or wider",
        ),
        FilesError::EmptyPerception => ApiError::bad_request("the view is empty"),
        FilesError::ContentGone => ApiError::new(
            StatusCode::NOT_FOUND,
            "content_gone",
            "the file's content is no longer available",
        ),
        FilesError::Transcription => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "transcription_unavailable",
            "the recording could not be transcribed right now; try again",
        ),
    }
}

/// 413 for a file over the server's limit.
pub(crate) fn too_large_file(limit: usize) -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        "file_too_large",
        format!(
            "the file is larger than the limit of {} MB",
            (limit / (1024 * 1024)).max(1)
        ),
    )
    .with_details(json!({ "limit": limit }))
}

impl From<FilesError> for ApiError {
    fn from(e: FilesError) -> Self {
        files(&e)
    }
}

impl From<RuntimeError> for ApiError {
    fn from(e: RuntimeError) -> Self {
        match &e {
            RuntimeError::Control(c) => control(c),
            RuntimeError::Store(s) => store(s),
            RuntimeError::Policy(p) => policy(p),
            RuntimeError::Model(m) => upstream(m),
            RuntimeError::Graph(g) => graph(g),
            RuntimeError::Ontology(o) => ontology(o),
            RuntimeError::Conflict(c) => conflict(c),
            RuntimeError::Interview(i) => interview(i),
            RuntimeError::Answer(a) => answer(a),
            RuntimeError::Skill(s) => skill(s),
            RuntimeError::Chat(c) => chat(c),
            RuntimeError::Pack(_) => internal(&e),
            RuntimeError::Connector(c) => connector(c),
            RuntimeError::UnknownConnector(_) => ApiError::not_found(),
            RuntimeError::UnknownTenant(_) => ApiError::unauthorized(),
            RuntimeError::Queue(q) => {
                // The work was not queued: say so rather than report success.
                tracing::error!(error = %q, "job queue unavailable");
                ApiError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "queue_unavailable",
                    "the job queue is unavailable; try again",
                )
            }
            RuntimeError::Vault(VaultError::Shredded) => ApiError::source_erased(),
            RuntimeError::Belief(_)
            | RuntimeError::Ingest(_)
            | RuntimeError::Kernel(_)
            | RuntimeError::Vault(_)
            | RuntimeError::PacksNotBuilt(_)
            | RuntimeError::Index(_) => internal(&e),
            RuntimeError::Files(f) => files(f),
            RuntimeError::NoVault => no_vault(),
        }
    }
}

impl From<ChatError> for ApiError {
    fn from(e: ChatError) -> Self {
        chat(&e)
    }
}

impl From<ConnectorError> for ApiError {
    fn from(e: ConnectorError) -> Self {
        connector(&e)
    }
}

impl From<SkillError> for ApiError {
    fn from(e: SkillError) -> Self {
        skill(&e)
    }
}

impl From<GraphError> for ApiError {
    fn from(e: GraphError) -> Self {
        graph(&e)
    }
}

impl From<StoreError> for ApiError {
    fn from(e: StoreError) -> Self {
        store(&e)
    }
}

impl From<PolicyError> for ApiError {
    fn from(e: PolicyError) -> Self {
        policy(&e)
    }
}

impl From<InterviewError> for ApiError {
    fn from(e: InterviewError) -> Self {
        interview(&e)
    }
}

impl From<ConflictError> for ApiError {
    fn from(e: ConflictError) -> Self {
        conflict(&e)
    }
}

impl From<OntologyError> for ApiError {
    fn from(e: OntologyError) -> Self {
        ontology(&e)
    }
}

impl From<AnswerError> for ApiError {
    fn from(e: AnswerError) -> Self {
        answer(&e)
    }
}
