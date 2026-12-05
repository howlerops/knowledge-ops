//! Errors of the Postgres control plane. Messages never contain the database URL.

use ko_control::ControlError;

#[derive(Debug, thiserror::Error)]
pub enum PgError {
    #[error("database error: {0}")]
    Db(#[from] sqlx::Error),
    #[error("migration {version} ({name}) failed: {source}")]
    Migration {
        version: i32,
        name: &'static str,
        source: sqlx::Error,
    },
    #[error("applied migration {version} is named {applied:?} here but {expected:?} in this build")]
    MigrationMismatch {
        version: i32,
        applied: String,
        expected: &'static str,
    },
    #[error("cannot encode or decode stored JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("stored data is invalid: {0}")]
    Corrupt(String),
}

impl From<PgError> for ControlError {
    fn from(e: PgError) -> Self {
        ControlError::Backend(e.to_string())
    }
}
