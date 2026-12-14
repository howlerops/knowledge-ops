//! Video bytes as sealed chunks on the vault's volume (spec 0214).
//!
//! A small file's bytes are one sealed envelope in a vault secret, read whole. A video is too
//! large for that (the envelope is base64 inside a JSON record inside another, about 1.8 times
//! the bytes on disk, and read whole into memory), so it is cut into chunks of [`CHUNK`] bytes,
//! each sealed under the item's own content key (`file:<id>`, the same key as a small file's
//! bytes) and written as one file under the media directory's `blobs/<tenant>/<item>/`. The
//! envelope is binary, so a chunk takes its own size on disk plus 40 bytes or so. Key frames
//! live beside the chunks, sealed the same way.
//!
//! Erasure shreds the content key first (every chunk and frame becomes unreadable at once,
//! wherever a copy went), then removes the directory. A chunk's plaintext starts with its index,
//! checked on reading, so chunks cannot be swapped within an item unnoticed.

use std::path::{Path, PathBuf};

use ko_kernel::TenantId;
use ko_vault::{Sealed, Vault};

use crate::error::FilesError;
use crate::media::create_private_dir;
use crate::types::ItemId;

/// Bytes of video in one chunk (4 MiB).
pub const CHUNK: u64 = 4 * 1024 * 1024;

const MAGIC: &[u8; 4] = b"KOC1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    /// The `n`th chunk of the video.
    Chunk(u64),
    /// The `n`th key frame (JPEG).
    Frame(u64),
    /// How far reading the item has come (spec 0216): the parts transcribed so far and the
    /// frames taken, so a cut job resumes. Removed once the result is recorded.
    Progress,
}

impl Part {
    fn file(&self) -> String {
        match self {
            Part::Chunk(n) => format!("c-{n:08}"),
            Part::Frame(n) => format!("f-{n:04}"),
            Part::Progress => "progress".to_owned(),
        }
    }

    /// What the plaintext starts with: the kind and the index.
    fn tag(&self) -> [u8; 9] {
        let (kind, n) = match self {
            Part::Chunk(n) => (b'c', *n),
            Part::Frame(n) => (b'f', *n),
            Part::Progress => (b'p', 0),
        };
        let mut t = [0u8; 9];
        t[0] = kind;
        t[1..].copy_from_slice(&n.to_le_bytes());
        t
    }
}

fn io(e: &std::io::Error) -> FilesError {
    // Only the kind: an OS message can hold a path.
    FilesError::Corrupt(format!("media storage: {:?}", e.kind()))
}

/// The sealed parts of videos, under one directory.
#[derive(Debug, Clone)]
pub(crate) struct ChunkStore {
    root: PathBuf,
}

impl ChunkStore {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub(crate) fn item_dir(&self, tenant: TenantId, item: ItemId) -> PathBuf {
        self.root
            .join(tenant.as_uuid().to_string())
            .join(item.to_string())
    }

    fn path(&self, tenant: TenantId, item: ItemId, part: Part) -> PathBuf {
        self.item_dir(tenant, item).join(part.file())
    }

    /// Seals `bytes` under the item's content key and writes it (atomically: a temporary file,
    /// synced, then renamed). Writing a part again replaces it.
    pub(crate) async fn put(
        &self,
        vault: &Vault,
        tenant: TenantId,
        item: ItemId,
        part: Part,
        bytes: &[u8],
    ) -> Result<(), FilesError> {
        let mut plain = Vec::with_capacity(bytes.len() + 9);
        plain.extend_from_slice(&part.tag());
        plain.extend_from_slice(bytes);
        let sealed = vault
            .seal(tenant, &crate::files::data_key(item), &plain)
            .await?;
        drop(plain);
        let encoded = encode(&sealed)?;
        let dir = self.item_dir(tenant, item);
        let path = self.path(tenant, item, part);
        tokio::task::spawn_blocking(move || write_atomic(&dir, &path, &encoded))
            .await
            .map_err(|_| FilesError::Corrupt("media storage task failed".to_owned()))?
            .map_err(|e| io(&e))
    }

    /// The part's bytes. `None` when it was never written or the item's key was shredded.
    pub(crate) async fn get(
        &self,
        vault: &Vault,
        tenant: TenantId,
        item: ItemId,
        part: Part,
    ) -> Result<Option<Vec<u8>>, FilesError> {
        let path = self.path(tenant, item, part);
        let raw = match tokio::fs::read(&path).await {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io(&e)),
        };
        let sealed = decode(&raw)?;
        drop(raw);
        let Some(mut plain) = vault
            .open(tenant, &crate::files::data_key(item), &sealed)
            .await?
        else {
            return Ok(None);
        };
        if plain.len() < 9 || plain[..9] != part.tag() {
            return Err(FilesError::Corrupt(
                "a stored video part is out of place".to_owned(),
            ));
        }
        plain.drain(..9);
        Ok(Some(plain))
    }

    pub(crate) async fn exists(&self, tenant: TenantId, item: ItemId, part: Part) -> bool {
        tokio::fs::try_exists(self.path(tenant, item, part))
            .await
            .unwrap_or(false)
    }

    /// Removes one part of the item, if it is there. Best effort (logged).
    pub(crate) async fn delete(&self, tenant: TenantId, item: ItemId, part: Part) {
        match tokio::fs::remove_file(self.path(tenant, item, part)).await {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!(kind = ?e.kind(), "a stored part could not be removed"),
        }
    }

    /// The bytes the item's parts take on disk now (sealed, so a little over their plaintext).
    pub(crate) async fn bytes_on_disk(&self, tenant: TenantId, item: ItemId) -> u64 {
        let dir = self.item_dir(tenant, item);
        tokio::task::spawn_blocking(move || {
            std::fs::read_dir(dir)
                .map(|entries| {
                    entries
                        .flatten()
                        .filter_map(|e| e.metadata().ok())
                        .filter(|m| m.is_file())
                        .map(|m| m.len())
                        .sum()
                })
                .unwrap_or(0)
        })
        .await
        .unwrap_or(0)
    }

    /// Removes every part of the item. Idempotent.
    pub(crate) async fn remove(&self, tenant: TenantId, item: ItemId) -> Result<(), FilesError> {
        match tokio::fs::remove_dir_all(self.item_dir(tenant, item)).await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io(&e)),
        }
    }

    /// Whether anything of the item is on disk (for tests of erasure and for the sweep).
    pub(crate) async fn any(&self, tenant: TenantId, item: ItemId) -> bool {
        tokio::fs::try_exists(self.item_dir(tenant, item))
            .await
            .unwrap_or(false)
    }
}

/// `KOC1`, then the nonce and the algorithm (each with a one-byte length), then the ciphertext.
fn encode(s: &Sealed) -> Result<Vec<u8>, FilesError> {
    let (nonce, alg) = (s.nonce.as_slice(), s.alg.as_bytes());
    let (Ok(n), Ok(a)) = (u8::try_from(nonce.len()), u8::try_from(alg.len())) else {
        return Err(FilesError::Corrupt("sealed part".to_owned()));
    };
    let mut out = Vec::with_capacity(6 + nonce.len() + alg.len() + s.ciphertext.len());
    out.extend_from_slice(MAGIC);
    out.push(n);
    out.extend_from_slice(nonce);
    out.push(a);
    out.extend_from_slice(alg);
    out.extend_from_slice(&s.ciphertext);
    Ok(out)
}

fn decode(raw: &[u8]) -> Result<Sealed, FilesError> {
    let bad = || FilesError::Corrupt("a stored video part is damaged".to_owned());
    let rest = raw.strip_prefix(MAGIC).ok_or_else(bad)?;
    let (&n, rest) = rest.split_first().ok_or_else(bad)?;
    let (nonce, rest) = rest.split_at_checked(n as usize).ok_or_else(bad)?;
    let (&a, rest) = rest.split_first().ok_or_else(bad)?;
    let (alg, ct) = rest.split_at_checked(a as usize).ok_or_else(bad)?;
    Ok(Sealed {
        nonce: nonce.to_vec(),
        ciphertext: ct.to_vec(),
        alg: String::from_utf8(alg.to_vec()).map_err(|_| bad())?,
    })
}

fn write_atomic(dir: &Path, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    create_private_dir(dir)?;
    let tmp = dir.join(format!(".tmp-{}", uuid::Uuid::new_v4().simple()));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let result = (|| {
        let mut f = opts.open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_envelope_round_trips_and_damage_is_caught() {
        let s = Sealed {
            nonce: vec![1; 12],
            ciphertext: vec![7; 40],
            alg: "AES-256-GCM".to_owned(),
        };
        let raw = encode(&s).unwrap_or_default();
        assert_eq!(decode(&raw).ok(), Some(s));
        assert!(decode(&raw[..10]).is_err());
        assert!(decode(b"nope").is_err());
    }
}
