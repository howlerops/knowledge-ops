//! The ciphertext envelope.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ko_kernel::SealedText;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::VaultError;

/// An encrypted payload: nonce, ciphertext (with its authentication tag) and the algorithm.
/// Serialises as base64 strings. It holds no key material.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sealed {
    #[serde(with = "b64")]
    pub nonce: Vec<u8>,
    #[serde(with = "b64")]
    pub ciphertext: Vec<u8>,
    pub alg: String,
}

impl std::fmt::Debug for Sealed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sealed")
            .field("alg", &self.alg)
            .field("len", &self.ciphertext.len())
            .finish()
    }
}

impl From<&Sealed> for SealedText {
    fn from(s: &Sealed) -> Self {
        SealedText {
            nonce: STANDARD.encode(&s.nonce),
            ciphertext: STANDARD.encode(&s.ciphertext),
            alg: s.alg.clone(),
        }
    }
}

impl TryFrom<&SealedText> for Sealed {
    type Error = VaultError;

    fn try_from(t: &SealedText) -> Result<Self, VaultError> {
        Ok(Sealed {
            nonce: STANDARD
                .decode(&t.nonce)
                .map_err(|_| VaultError::Corrupt)?,
            ciphertext: STANDARD
                .decode(&t.ciphertext)
                .map_err(|_| VaultError::Corrupt)?,
            alg: t.alg.clone(),
        })
    }
}

pub(crate) mod b64 {
    use super::*;

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        STANDARD
            .decode(s)
            .map_err(|_| serde::de::Error::custom("invalid base64"))
    }
}
