use ko_store::StoreError;
use slate_kernel::KernelError;

/// Errors of this crate that are not `StoreError`s yet.
#[derive(Debug, thiserror::Error)]
pub enum SlateError {
    #[error("schema: {0}")]
    Schema(String),
    #[error("slate-orm: {0}")]
    Kernel(#[from] KernelError),
    #[error("encode or decode: {0}")]
    Codec(String),
    #[error("io: {0}")]
    Io(String),
}

impl From<SlateError> for StoreError {
    fn from(e: SlateError) -> Self {
        StoreError::Backend(e.to_string())
    }
}
