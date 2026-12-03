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
use ko_graph::GraphError;
use ko_interview::InterviewError;
use ko_ontology::OntologyError;
use ko_policy::PolicyError;
use ko_skills::SkillError;
use ko_store::StoreError;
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
    }
}

fn graph(e: &GraphError) -> ApiError {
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
            RuntimeError::Belief(_)
            | RuntimeError::Ingest(_)
            | RuntimeError::Kernel(_)
            | RuntimeError::Vault(_)
            | RuntimeError::Index(_)
            // Part B maps file errors to their own responses (spec 0051).
            | RuntimeError::Files(_)
            | RuntimeError::NoVault => internal(&e),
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
