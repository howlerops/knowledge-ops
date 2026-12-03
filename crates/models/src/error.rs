use crate::Purpose;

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
    /// The reply was cut off by the output limit; the same request would truncate again.
    #[error("reply to the {purpose:?} request was cut off at the {max_tokens}-token output limit")]
    Truncated { purpose: Purpose, max_tokens: u32 },
    #[error("scripted error: {0}")]
    Scripted(String),
}
