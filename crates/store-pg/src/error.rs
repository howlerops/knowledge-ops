//! Errors of the parts of `PgStore` that are not the `Store` trait.

use ko_store::StoreError;

/// Why connecting, migrating or scrubbing failed. The `Store` methods return `StoreError`
/// (the trait's type); a `PgStoreError` becomes `StoreError::Backend` or the matching variant.
#[derive(Debug, thiserror::Error)]
pub enum PgStoreError {
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("invalid database url: {0}")]
    InvalidUrl(String),
    #[error("the tenant has no graph")]
    GraphNotFound,
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl From<PgStoreError> for StoreError {
    fn from(e: PgStoreError) -> Self {
        match e {
            PgStoreError::GraphNotFound => StoreError::GraphNotFound,
            PgStoreError::Store(s) => s,
            other => StoreError::Backend(other.to_string()),
        }
    }
}

/// Marks the message of a backend error that Postgres reported as a deadlock (SQLSTATE 40P01). The
/// transaction that got it was rolled back, so a commit may be tried again (`is_deadlock`).
pub(crate) const DEADLOCK_TAG: &str = "[40P01]";

/// SQLSTATE of a database error, if `e` is one.
pub(crate) fn sqlstate(e: &sqlx::Error) -> Option<String> {
    e.as_database_error()
        .and_then(|d| d.code().map(|c| c.into_owned()))
}

/// Postgres chose this session as the victim of a deadlock; nothing it did in the transaction stays.
pub(crate) fn is_deadlock_error(e: &sqlx::Error) -> bool {
    sqlstate(e).as_deref() == Some("40P01")
}

/// `LOCK TABLE .. NOWAIT` or `lock_timeout` refused a lock (SQLSTATE 55P03).
pub(crate) fn is_lock_unavailable(e: &sqlx::Error) -> bool {
    sqlstate(e).as_deref() == Some("55P03")
}

/// Whether a commit failed because Postgres rolled it back as a deadlock victim.
pub(crate) fn is_deadlock(e: &StoreError) -> bool {
    matches!(e, StoreError::Backend(m) if m.starts_with(DEADLOCK_TAG))
}

/// `sqlx` (or any displayable) error as the trait's backend error. A deadlock victim's message
/// starts with [`DEADLOCK_TAG`], so the commit path can tell it from the other failures.
pub(crate) fn be<E: std::fmt::Display + 'static>(e: E) -> StoreError {
    if let Some(err) = (&e as &dyn std::any::Any).downcast_ref::<sqlx::Error>()
        && is_deadlock_error(err)
    {
        return StoreError::Backend(format!("{DEADLOCK_TAG} {e}"));
    }
    StoreError::Backend(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_map_to_the_traits_errors() {
        assert!(matches!(
            StoreError::from(PgStoreError::GraphNotFound),
            StoreError::GraphNotFound
        ));
        assert!(matches!(
            StoreError::from(PgStoreError::InvalidUrl("x".into())),
            StoreError::Backend(_)
        ));
        assert!(!is_deadlock(&be("deadlock detected")));
        assert!(matches!(
            StoreError::from(PgStoreError::Store(StoreError::EmptyCommit)),
            StoreError::EmptyCommit
        ));
    }
}
