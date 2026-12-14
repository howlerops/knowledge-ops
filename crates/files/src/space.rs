//! Free space on the data volume (spec 0216).
//!
//! The vault's secrets, the sealed video chunks, the job directories and the text index share
//! one volume (`/data` on Fly, 3 GB). When it fills, every write fails, not just uploads. So an
//! upload, a part of one and the temporary copy a video is read from are refused while the free
//! space they would leave is under a floor ([`crate::MediaConfig::min_free_bytes`], `KO_MIN_FREE_MB`,
//! 300 MB by default). The bytes that open uploads in parts are still owed count as used, so two
//! uploads that each fit alone cannot fill the disk together.
//!
//! Free space is read with `statvfs` on the media directory (or the nearest directory above it
//! that exists). A probe that cannot read it lets the request through: the check guards the disk,
//! it does not stop the server when the operating system will not say.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ko_kernel::TenantCtx;

use crate::files::Files;

/// Reads the bytes free for this process on the volume holding a path. `None`: unknown.
pub type FreeSpaceProbe = Arc<dyn Fn(&Path) -> Option<u64> + Send + Sync>;

/// What people see when the disk is too full for a file (the API's 507).
pub const NO_SPACE_MESSAGE: &str =
    "There isn't enough space for this file. Delete some files or ask an admin for more space.";

/// The volume would be left with less than the floor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not enough free space: {needed} bytes needed, {available} available, {floor} kept free")]
pub struct NoSpace {
    /// The bytes the refused write needed.
    pub needed: u64,
    /// The bytes free on the volume now, less what open uploads still owe.
    pub available: u64,
    /// The bytes always kept free.
    pub floor: u64,
}

/// The probe of a real server: `statvfs` on the nearest existing directory.
pub(crate) fn statvfs_probe() -> FreeSpaceProbe {
    Arc::new(|path: &Path| {
        let dir = existing_dir(path)?;
        match fs4::available_space(&dir) {
            Ok(n) => Some(n),
            Err(e) => {
                tracing::warn!(kind = ?e.kind(), "the free space of the data volume could not be read");
                None
            }
        }
    })
}

/// `path` or the nearest directory above it that exists.
fn existing_dir(path: &Path) -> Option<PathBuf> {
    let mut at = Some(path);
    while let Some(p) = at {
        if p.is_dir() {
            return Some(p.to_path_buf());
        }
        at = p.parent();
    }
    None
}

/// The pure rule: `incoming` more bytes fit when what is free, less what others still owe, less
/// `incoming`, stays at or above the floor.
pub(crate) fn fits(free: Option<u64>, owed: u64, incoming: u64, floor: u64) -> Result<(), NoSpace> {
    let Some(free) = free else {
        return Ok(());
    };
    if floor == 0 {
        return Ok(());
    }
    let available = free.saturating_sub(owed);
    if available.saturating_sub(incoming) < floor || incoming > available {
        return Err(NoSpace {
            needed: incoming,
            available,
            floor,
        });
    }
    Ok(())
}

impl Files {
    /// Replaces how the free space of the data volume is read (tests use a fixed number).
    pub fn with_free_space_probe(mut self, probe: FreeSpaceProbe) -> Self {
        self.free_space = probe;
        self
    }

    /// The bytes free on the data volume now, if they can be read.
    pub fn free_space(&self) -> Option<u64> {
        (self.free_space)(&self.media.dir)
    }

    /// Refuses `incoming` bytes when they would leave the data volume under the floor. The bytes
    /// the workspace's open uploads in parts still owe are not free (each workspace knows its
    /// own; production has one volume per server, and the floor is the margin for the rest).
    pub async fn check_space(&self, ctx: &TenantCtx, incoming: u64) -> Result<(), NoSpace> {
        let floor = self.media.min_free_bytes;
        if floor == 0 {
            return Ok(());
        }
        let free = self.free_space();
        if free.is_none() {
            return Ok(());
        }
        let owed = self.owed_by_open_uploads(ctx.tenant()).await;
        fits(free, owed, incoming, floor)
    }

    /// [`Files::check_space`] without counting what open uploads owe: for an upload's own parts,
    /// whose bytes its reservation already holds.
    pub(crate) fn check_space_alone(&self, incoming: u64) -> Result<(), NoSpace> {
        fits(self.free_space(), 0, incoming, self.media.min_free_bytes)
    }

    /// The media configuration's floor.
    pub fn min_free_bytes(&self) -> u64 {
        self.media.min_free_bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_floor_is_kept_and_what_is_owed_counts() {
        let mb = 1024 * 1024;
        assert!(fits(Some(1000 * mb), 0, 600 * mb, 300 * mb).is_ok());
        assert!(fits(Some(1000 * mb), 0, 701 * mb, 300 * mb).is_err());
        // 200 MB owed by an open upload is not free.
        let Err(e) = fits(Some(1000 * mb), 200 * mb, 600 * mb, 300 * mb) else {
            panic!("200 MB owed leaves too little")
        };
        assert_eq!(e.available, 800 * mb);
        assert_eq!(e.needed, 600 * mb);
        // Unknown free space, or no floor: let it through.
        assert!(fits(None, 0, u64::MAX, 300 * mb).is_ok());
        assert!(fits(Some(0), 0, 10, 0).is_ok());
        // Already under the floor: even a byte is refused.
        assert!(fits(Some(100 * mb), 0, 1, 300 * mb).is_err());
    }

    #[test]
    fn the_nearest_existing_directory_is_probed() {
        let tmp = std::env::temp_dir();
        let deep = tmp.join("ko-space-never-made").join("a").join("b");
        assert_eq!(existing_dir(&deep), Some(tmp.clone()));
        assert!(statvfs_probe()(&deep).is_some());
    }
}
