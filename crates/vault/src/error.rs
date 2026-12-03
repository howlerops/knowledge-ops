//! Errors of the vault. None of them carries plaintext or key material.

#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    /// A secret name or key id is empty, too long or contains control characters.
    #[error("invalid name")]
    InvalidName,
    /// Wrong key, wrong tenant, wrong key id or tampered data: deliberately not distinguished.
    #[error("decryption failed")]
    Decrypt,
    #[error("encryption failed")]
    Encrypt,
    #[error("unsupported algorithm")]
    UnsupportedAlg,
    /// The key was shredded; nothing can be sealed under it any more.
    #[error("key has been shredded")]
    Shredded,
    #[error("stored data is corrupt")]
    Corrupt,
    #[error("master key configuration is invalid")]
    BadMasterKey,
    #[error("randomness source failed")]
    Random,
    /// A key management service failure; the message comes from the implementation.
    #[error("kms: {0}")]
    Kms(String),
    #[error("storage: {0}")]
    Storage(String),
}
