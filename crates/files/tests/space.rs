//! Free space and open uploads (spec 0216): an upload, a part of one and the start of one are
//! refused while they would leave the data volume under its floor; what open uploads still owe
//! counts as used; open uploads are counted and swept.
//!
//! The free space is a number the test sets (`Files::with_free_space_probe`), never the disk's.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use common::*;
use ko_files::{
    FreeSpaceProbe, MediaConfig, NO_SPACE_MESSAGE, NewUpload, NoSpace, Placement, SESSION_TTL,
    UploadError,
};
use ko_kernel::LabelSet;

/// The floor every test keeps free (small numbers: the rule is the same at any scale).
const FLOOR: u64 = 100_000;

struct Disk {
    free: Arc<AtomicU64>,
    dir: PathBuf,
}

impl Disk {
    fn new(free: u64) -> Self {
        let dir = std::env::temp_dir().join(format!("ko-space-{}", uuid::Uuid::new_v4()));
        Self {
            free: Arc::new(AtomicU64::new(free)),
            dir,
        }
    }

    fn set(&self, free: u64) {
        self.free.store(free, Ordering::SeqCst);
    }

    fn probe(&self) -> FreeSpaceProbe {
        let free = self.free.clone();
        Arc::new(move |_| Some(free.load(Ordering::SeqCst)))
    }

    fn media(&self) -> MediaConfig {
        let mut m = MediaConfig::in_dir(&self.dir);
        m.min_free_bytes = FLOOR;
        m
    }
}

impl Drop for Disk {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn env_on(disk: &Disk) -> Env {
    let mut e = Env::new().await;
    e.files = e
        .files
        .clone()
        .with_media(disk.media())
        .with_free_space_probe(disk.probe());
    e
}

fn new_upload(name: &str, size: u64) -> NewUpload {
    NewUpload {
        name: name.to_owned(),
        declared_mime: Some("video/mp4".to_owned()),
        size,
        placement: Placement::Personal,
        labels: LabelSet::empty(),
        now: ts(10),
    }
}

fn no_space(r: Result<impl std::fmt::Debug, UploadError>) -> NoSpace {
    match r {
        Err(UploadError::NoSpace(n)) => n,
        other => panic!("expected no space, got {other:?}"),
    }
}

#[tokio::test]
async fn an_upload_is_refused_when_the_disk_is_nearly_full() {
    let disk = Disk::new(200_000);
    let e = env_on(&disk).await;
    let ctx = e.admin_ctx();

    // 150 kB would leave 50 kB, under the 100 kB floor: refused, nothing begun.
    let refused = no_space(
        e.files
            .begin_upload(&ctx, new_upload("big.mp4", 150_000))
            .await,
    );
    assert_eq!(refused.needed, 150_000);
    assert_eq!(refused.available, 200_000);
    assert_eq!(refused.floor, FLOOR);
    let open = e.files.open_upload_bytes(&ctx, ts(10)).await.unwrap();
    assert_eq!(open.count, 0);
    assert!(e.files.check_space(&ctx, 150_000).await.is_err());

    // 100 kB leaves exactly the floor: taken.
    assert!(e.files.check_space(&ctx, 100_000).await.is_ok());
    e.files
        .begin_upload(&ctx, new_upload("ok.mp4", 100_000))
        .await
        .unwrap();

    // The words people see are plain.
    assert_eq!(
        NO_SPACE_MESSAGE,
        "There isn't enough space for this file. Delete some files or ask an admin for more space."
    );
    assert!(!NO_SPACE_MESSAGE.contains('-'));
}

#[tokio::test]
async fn parts_and_beginnings_are_refused_below_the_floor() {
    let disk = Disk::new(1_000_000);
    let e = env_on(&disk).await;
    let ctx = e.admin_ctx();

    // One upload of 600 kB fits; it now owes the disk 600 kB.
    let a = e
        .files
        .begin_upload(&ctx, new_upload("a.mp4", 600_000))
        .await
        .unwrap();
    // A second of 400 kB would fit alone, but not beside what the first still owes.
    let refused = no_space(
        e.files
            .begin_upload(&ctx, new_upload("b.mp4", 400_000))
            .await,
    );
    assert_eq!(
        refused.available, 400_000,
        "the first upload's bytes are not free"
    );

    // The disk fills from elsewhere: the first upload's part is refused, and nothing is stored.
    disk.set(120_000);
    let part = vec![7u8; 600_000];
    no_space(e.files.put_part(&ctx, a.id, 0, &part, ts(11)).await);
    let state = e.files.upload_state(&ctx, a.id, ts(11)).await.unwrap();
    assert!(state.received.is_empty());

    // Space again: the part goes in, and the upload owes nothing more.
    disk.set(1_000_000);
    e.files
        .put_part(&ctx, a.id, 0, &part, ts(12))
        .await
        .unwrap();
    let open = e.files.open_upload_bytes(&ctx, ts(12)).await.unwrap();
    assert_eq!(open.remaining, 0);
    e.files
        .begin_upload(&ctx, new_upload("b.mp4", 400_000))
        .await
        .unwrap();
}

#[tokio::test]
async fn open_uploads_are_counted_and_swept() {
    let disk = Disk::new(u64::MAX / 2);
    let e = env_on(&disk).await;
    let ctx = e.admin_ctx();
    let a = e
        .files
        .begin_upload(&ctx, new_upload("a.mp4", 1_000))
        .await
        .unwrap();
    e.files
        .begin_upload(&ctx, new_upload("b.mp4", 3_000))
        .await
        .unwrap();
    let open = e.files.open_upload_bytes(&ctx, ts(10)).await.unwrap();
    assert_eq!(
        (open.count, open.declared, open.remaining),
        (2, 4_000, 4_000)
    );

    // A stored part is no longer owed (its sealed bytes are on the disk).
    e.files
        .put_part(&ctx, a.id, 0, &[1u8; 1_000], ts(10))
        .await
        .unwrap();
    let open = e.files.open_upload_bytes(&ctx, ts(10)).await.unwrap();
    assert_eq!(
        (open.count, open.declared, open.remaining),
        (2, 4_000, 3_000)
    );

    // Past their time both are swept: they count for nothing any more.
    let later = ts(10) + SESSION_TTL + chrono::Duration::seconds(1);
    let open = e.files.open_upload_bytes(&ctx, later).await.unwrap();
    assert_eq!(open, ko_files::OpenUploads::default());
    assert_eq!(e.files.sweep_expired_uploads(&ctx, later).await, 0);
}

#[tokio::test]
async fn an_unreadable_probe_lets_the_upload_through() {
    let disk = Disk::new(0);
    let mut e = env_on(&disk).await;
    // The operating system will not say: the check guards the disk, it does not stop the server.
    e.files = e.files.clone().with_free_space_probe(Arc::new(|_| None));
    let ctx = e.admin_ctx();
    assert!(e.files.free_space().is_none());
    e.files
        .begin_upload(&ctx, new_upload("a.mp4", 900_000))
        .await
        .unwrap();
    // A floor of 0 turns the check off as well.
    let mut off = disk.media();
    off.min_free_bytes = 0;
    e.files = e
        .files
        .clone()
        .with_media(off)
        .with_free_space_probe(disk.probe());
    assert!(e.files.check_space(&ctx, 900_000).await.is_ok());
}
