//! Control-plane errors. Messages never contain secrets.

use crate::TenantStatus;
use ko_models::ModelError;

#[derive(Debug, thiserror::Error)]
pub enum ControlError {
    #[error("slug already taken: {0}")]
    SlugTaken(String),
    #[error("domain already mapped to another tenant: {0}")]
    DomainTaken(String),
    #[error("invalid slug: {0}")]
    BadSlug(String),
    #[error("invalid tenant name: {0}")]
    BadName(&'static str),
    #[error("not found")]
    NotFound,
    #[error("tenant is not active: {0:?}")]
    TenantNotActive(TenantStatus),
    #[error("missing secret: {0}")]
    MissingSecret(&'static str),
    #[error("model base URL not allowed: {0}")]
    BaseUrl(#[from] crate::BaseUrlError),
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error("backend error: {0}")]
    Backend(String),
}
