//! The only module that touches the cipher. Thin wrappers over `aes-gcm`, `hkdf` and `rand`.

use aes_gcm::aead::Payload;
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use rand::TryRng;
use rand::rngs::SysRng;
use zeroize::Zeroize;

use crate::error::VaultError;

pub const ALG: &str = "AES-256-GCM";
pub const KEY_LEN: usize = 32;
pub const NONCE_LEN: usize = 12;

/// A 256-bit key that is wiped on drop and never printed.
pub struct SecretKey([u8; KEY_LEN]);

impl SecretKey {
    pub fn from_array(bytes: [u8; KEY_LEN]) -> Self {
        Self(bytes)
    }

    pub fn from_slice(bytes: &[u8]) -> Result<Self, VaultError> {
        let arr: [u8; KEY_LEN] = bytes.try_into().map_err(|_| VaultError::Corrupt)?;
        Ok(Self(arr))
    }

    pub fn random() -> Result<Self, VaultError> {
        let mut k = [0u8; KEY_LEN];
        fill(&mut k)?;
        Ok(Self(k))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl Drop for SecretKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl std::fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretKey(<redacted>)")
    }
}

/// Fills `buf` from the operating system's randomness.
pub fn fill(buf: &mut [u8]) -> Result<(), VaultError> {
    SysRng.try_fill_bytes(buf).map_err(|_| VaultError::Random)
}

/// Encrypts under a fresh random nonce. Returns `(nonce, ciphertext || tag)`.
pub fn encrypt(
    key: &[u8],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<(Vec<u8>, Vec<u8>), VaultError> {
    let cipher = cipher(key).map_err(|_| VaultError::Encrypt)?;
    let mut nonce_bytes = [0u8; NONCE_LEN];
    fill(&mut nonce_bytes)?;
    let nonce = Nonce::<aes_gcm::aead::consts::U12>::from(nonce_bytes);
    let ct = aes_gcm::aead::Aead::encrypt(
        &cipher,
        &nonce,
        Payload {
            msg: plaintext,
            aad,
        },
    )
    .map_err(|_| VaultError::Encrypt)?;
    Ok((nonce_bytes.to_vec(), ct))
}

pub fn decrypt(
    key: &[u8],
    aad: &[u8],
    nonce: &[u8],
    ciphertext: &[u8],
) -> Result<Vec<u8>, VaultError> {
    let cipher = cipher(key).map_err(|_| VaultError::Decrypt)?;
    let nonce_bytes: [u8; NONCE_LEN] = nonce.try_into().map_err(|_| VaultError::Decrypt)?;
    let nonce = Nonce::<aes_gcm::aead::consts::U12>::from(nonce_bytes);
    aes_gcm::aead::Aead::decrypt(
        &cipher,
        &nonce,
        Payload {
            msg: ciphertext,
            aad,
        },
    )
    .map_err(|_| VaultError::Decrypt)
}

fn cipher(key: &[u8]) -> Result<Aes256Gcm, ()> {
    Aes256Gcm::new_from_slice(key).map_err(|_| ())
}
