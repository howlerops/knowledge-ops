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

/// `sqlx` (or any displayable) error as the trait's backend error.
pub(crate) fn be(e: impl std::fmt::Display) -> StoreError {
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
        assert!(matches!(
            StoreError::from(PgStoreError::Store(StoreError::EmptyCommit)),
            StoreError::EmptyCommit
        ));
    }
}
