/// Errors from model providers. Messages never contain API keys.
#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("http error: {0}")]
    Http(String),
    #[error("provider returned status {status}: {body}")]
    Status { status: u16, body: String },
    #[error("invalid response: {0}")]
    InvalidResponse(String),
    #[error("schema violation: {0}")]
    SchemaViolation(String),
    #[error("no fixture: {0}")]
    NoFixture(String),
    #[error("not permitted: {0}")]
    NotPermitted(String),
    #[error("scripted error: {0}")]
    Scripted(String),
}
