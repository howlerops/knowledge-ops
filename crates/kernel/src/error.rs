//! Kernel error type.

/// Errors produced by kernel constructors and conversions.
#[derive(Debug, thiserror::Error, PartialEq)]
pub enum KernelError {
    #[error("invalid label: {0}")]
    InvalidLabel(String),
    #[error("invalid branch name: {0}")]
    InvalidBranchName(String),
    #[error("type mismatch: expected {expected}, found {found}")]
    TypeMismatch { expected: String, found: String },
    #[error("decode error: {0}")]
    Decode(String),
}
