//! Uploads in parts (spec 0214): a large file (a video) is sent in parts of [`PART_BYTES`], each
//! its own request, so one dropped request costs one part, and no request is over the server's
//! single-request cap. A part can be sent again; the upload is put together once every part is
//! there.
//!
//! The parts are sealed straight into the item's chunks on the media volume (four chunks a
//! part), under the content key of the item the upload will become, so finishing a video writes
//! no second copy. An upload is kept for [`SESSION_TTL`]; an older one is removed (its parts
//! and its key) by the next upload that starts in the workspace.

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use hmac::Mac;
use ko_kernel::{Label, LabelSet, PersonId, TenantCtx, TenantId};
use ko_store::Ref;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::chunks::{CHUNK, Part};
use crate::detect::{Kind, media_kind};
use crate::error::FilesError;
use crate::files::{Files, data_key, person_of, retry};
use crate::types::{Extraction, Item, ItemId, Placement, Upload, Uploaded};

/// Bytes in one part of an upload (16 MiB); the last part holds the rest.
pub const PART_BYTES: u64 = 16 * 1024 * 1024;
/// How long an unfinished upload is kept.
pub const SESSION_TTL: chrono::Duration = chrono::Duration::hours(24);
const SESSION_PREFIX: &str = "upload:";
const CHUNKS_PER_PART: u64 = PART_BYTES / CHUNK;

/// An upload in parts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UploadId(Uuid);

impl UploadId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for UploadId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for UploadId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl FromStr for UploadId {
    type Err = uuid::Error;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Uuid::from_str(s).map(Self)
    }
}

/// An upload in parts to start.
#[derive(Debug, Clone)]
pub struct NewUpload {
    pub name: String,
    /// Only a hint, as for [`Upload`].
    pub declared_mime: Option<String>,
    /// The whole file's size in bytes.
    pub size: u64,
    pub placement: Placement,
    pub labels: LabelSet,
    pub now: DateTime<Utc>,
}

/// Where an upload in parts stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadState {
    pub id: UploadId,
    pub size: u64,
    pub part_bytes: u64,
    pub parts: u32,
    /// Parts stored, in order.
    pub received: Vec<u32>,
    /// Parts still to send, in order.
    pub missing: Vec<u32>,
    pub expires_at: DateTime<Utc>,
}

/// Why an upload in parts was refused.
#[derive(Debug, thiserror::Error)]
pub enum UploadError {
    #[error(transparent)]
    Files(#[from] FilesError),
    /// No such upload, or not the caller's, or it expired (the same answer for all three).
    #[error("unknown upload")]
    UnknownUpload,
    #[error("part {part} is not a part of this upload")]
    NoSuchPart { part: u32 },
    #[error("part {part} must be {expected} bytes; it was {got}")]
    WrongPartSize { part: u32, expected: u64, got: u64 },
    #[error("{} part(s) of the upload are still missing", missing.len())]
    Incomplete { missing: Vec<u32> },
    /// The data volume would be left with less free space than it keeps (spec 0216). Nothing
    /// was written.
    #[error(transparent)]
    NoSpace(#[from] crate::space::NoSpace),
}

/// The workspace's unfinished uploads in parts (spec 0216): they count against the storage
/// quota at their declared size, and what they still owe is not free space.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OpenUploads {
    pub count: usize,
    /// The sizes they declared, together.
    pub declared: u64,
    /// The bytes still to arrive, together.
    pub remaining: u64,
}

#[derive(Serialize, Deserialize)]
struct Session {
    v: u8,
    item: ItemId,
    person: PersonId,
    name: String,
    declared: Option<String>,
    size: u64,
    placement: Placement,
    labels: Vec<String>,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
}

impl Session {
    fn parts(&self) -> u32 {
        u32::try_from(self.size.div_ceil(PART_BYTES)).unwrap_or(u32::MAX)
    }

    fn part_len(&self, part: u32) -> u64 {
        let start = u64::from(part) * PART_BYTES;
        PART_BYTES.min(self.size.saturating_sub(start))
    }

    fn labels(&self) -> Result<LabelSet, FilesError> {
        let mut labels = Vec::new();
        for l in &self.labels {
            labels.push(Label::new(l)?);
        }
        Ok(LabelSet::from_labels(labels))
    }
}

fn secret_name(id: UploadId) -> String {
    format!("{SESSION_PREFIX}{id}")
}

impl Files {
    /// Starts an upload in parts. The same checks as a one-request upload are made now (the
    /// place, the right to write there, the labels, the size against the workspace's limit) and
    /// again when it is finished.
    pub async fn begin_upload(
        &self,
        ctx: &TenantCtx,
        new: NewUpload,
    ) -> Result<UploadState, UploadError> {
        let person = person_of(ctx)?;
        if new.size == 0 {
            return Err(FilesError::Empty.into());
        }
        // A file that says it is a video is held to the video cap now (the bytes decide at the
        // end); anything else may be a video too, so the larger of the two limits stands.
        let declared = new.declared_mime.as_deref().unwrap_or("");
        let limit =
            if crate::search::file_group(declared, &new.name) == crate::search::FileGroup::Video {
                self.video_cap(ctx).await?
            } else {
                self.upload_limit(ctx).await?
            };
        if new.size > limit {
            return Err(too_large(new.size, limit).into());
        }
        let view = self
            .graph
            .view(ctx, &Ref::main())
            .await
            .map_err(FilesError::from)?;
        let plan = self.plan(&view, person, &new.placement).await?;
        self.check_write(view.principal(), &plan)?;
        self.require_labels_held(view.principal(), &new.labels)?;
        let tenant = ctx.tenant();
        self.sweep_uploads(tenant, new.now).await;
        // The whole file must fit above the floor, with what other open uploads still owe.
        self.check_space(ctx, new.size).await?;

        let id = UploadId::new();
        let session = Session {
            v: 1,
            item: ItemId::new(),
            person,
            name: new.name,
            declared: new.declared_mime,
            size: new.size,
            placement: new.placement,
            labels: new.labels.iter().map(|l| l.as_str().to_owned()).collect(),
            created_at: new.now,
            expires_at: new.now + SESSION_TTL,
        };
        let json = serde_json::to_string(&session)
            .map_err(|_| FilesError::Corrupt("upload".to_owned()))?;
        self.vault
            .put_secret(tenant, &secret_name(id), &json)
            .await
            .map_err(FilesError::from)?;
        Ok(self.state_of(tenant, id, &session).await)
    }

    async fn session(
        &self,
        ctx: &TenantCtx,
        id: UploadId,
        now: DateTime<Utc>,
    ) -> Result<Session, UploadError> {
        let person = person_of(ctx)?;
        let Some(json) = self
            .vault
            .get_secret(ctx.tenant(), &secret_name(id))
            .await
            .map_err(FilesError::from)?
        else {
            return Err(UploadError::UnknownUpload);
        };
        let session: Session =
            serde_json::from_str(&json).map_err(|_| FilesError::Corrupt("upload".to_owned()))?;
        if session.person != person {
            return Err(UploadError::UnknownUpload);
        }
        if session.expires_at <= now {
            self.drop_session(ctx.tenant(), id, &session, now).await;
            return Err(UploadError::UnknownUpload);
        }
        Ok(session)
    }

    async fn received(&self, tenant: TenantId, session: &Session, part: u32) -> bool {
        let first = u64::from(part) * CHUNKS_PER_PART;
        let n = session.part_len(part).div_ceil(CHUNK);
        for c in first..first + n {
            if !self
                .chunks
                .exists(tenant, session.item, Part::Chunk(c))
                .await
            {
                return false;
            }
        }
        true
    }

    async fn state_of(&self, tenant: TenantId, id: UploadId, session: &Session) -> UploadState {
        let mut received = Vec::new();
        let mut missing = Vec::new();
        for part in 0..session.parts() {
            if self.received(tenant, session, part).await {
                received.push(part);
            } else {
                missing.push(part);
            }
        }
        UploadState {
            id,
            size: session.size,
            part_bytes: PART_BYTES,
            parts: session.parts(),
            received,
            missing,
            expires_at: session.expires_at,
        }
    }

    /// Where the caller's upload stands: which parts are stored and which are missing (what a
    /// client resuming after a dropped request sends again).
    pub async fn upload_state(
        &self,
        ctx: &TenantCtx,
        id: UploadId,
        now: DateTime<Utc>,
    ) -> Result<UploadState, UploadError> {
        let session = self.session(ctx, id, now).await?;
        Ok(self.state_of(ctx.tenant(), id, &session).await)
    }

    /// Stores part `part` (from 0). Every part is [`PART_BYTES`] long but the last, which holds
    /// the rest. Sending a part again replaces it.
    pub async fn put_part(
        &self,
        ctx: &TenantCtx,
        id: UploadId,
        part: u32,
        bytes: &[u8],
        now: DateTime<Utc>,
    ) -> Result<(), UploadError> {
        let session = self.session(ctx, id, now).await?;
        if part >= session.parts() {
            return Err(UploadError::NoSuchPart { part });
        }
        let expected = session.part_len(part);
        if bytes.len() as u64 != expected {
            return Err(UploadError::WrongPartSize {
                part,
                expected,
                got: bytes.len() as u64,
            });
        }
        // The upload's reservation was checked when it began; the disk may have filled since.
        self.check_space_alone(expected)?;
        let first = u64::from(part) * CHUNKS_PER_PART;
        for (k, piece) in bytes.chunks(CHUNK as usize).enumerate() {
            self.chunks
                .put(
                    &self.vault,
                    ctx.tenant(),
                    session.item,
                    Part::Chunk(first + k as u64),
                    piece,
                )
                .await?;
        }
        Ok(())
    }

    /// Gives up an upload: its parts and its key go. Idempotent for the caller's own uploads.
    pub async fn abort_upload(
        &self,
        ctx: &TenantCtx,
        id: UploadId,
        now: DateTime<Utc>,
    ) -> Result<(), UploadError> {
        let session = self.session(ctx, id, now).await?;
        self.drop_session(ctx.tenant(), id, &session, now).await;
        Ok(())
    }

    async fn drop_session(
        &self,
        tenant: TenantId,
        id: UploadId,
        session: &Session,
        now: DateTime<Utc>,
    ) {
        if let Err(e) = self.chunks.remove(tenant, session.item).await {
            tracing::warn!(error = %e, "the parts of an upload could not be removed");
        }
        let _ = self
            .vault
            .shred_at(tenant, &data_key(session.item), now)
            .await;
        let _ = self.vault.delete_secret(tenant, &secret_name(id)).await;
    }

    /// Removes the workspace's uploads that expired. Best effort. Returns how many went.
    async fn sweep_uploads(&self, tenant: TenantId, now: DateTime<Utc>) -> usize {
        let Ok(names) = self.vault.list_secrets(tenant).await else {
            return 0;
        };
        let mut swept = 0;
        for name in names {
            let Some(raw) = name.strip_prefix(SESSION_PREFIX) else {
                continue;
            };
            let Ok(id) = UploadId::from_str(raw) else {
                continue;
            };
            let Ok(Some(json)) = self.vault.get_secret(tenant, &name).await else {
                continue;
            };
            match serde_json::from_str::<Session>(&json) {
                Ok(s) if s.expires_at <= now => {
                    self.drop_session(tenant, id, &s, now).await;
                    swept += 1;
                }
                Ok(_) => {}
                Err(_) => {
                    let _ = self.vault.delete_secret(tenant, &name).await;
                }
            }
        }
        swept
    }

    /// Removes the workspace's expired uploads in parts (their parts and keys). The server's
    /// tick calls it, so an abandoned upload does not wait for the next one to be swept.
    pub async fn sweep_expired_uploads(&self, ctx: &TenantCtx, now: DateTime<Utc>) -> usize {
        self.sweep_uploads(ctx.tenant(), now).await
    }

    /// The workspace's unfinished uploads in parts, after the expired ones are swept.
    pub async fn open_upload_bytes(
        &self,
        ctx: &TenantCtx,
        now: DateTime<Utc>,
    ) -> Result<OpenUploads, FilesError> {
        let tenant = ctx.tenant();
        self.sweep_uploads(tenant, now).await;
        Ok(self.open_uploads(tenant).await)
    }

    /// The open uploads as they are (none swept).
    async fn open_uploads(&self, tenant: TenantId) -> OpenUploads {
        let mut open = OpenUploads::default();
        let Ok(names) = self.vault.list_secrets(tenant).await else {
            return open;
        };
        for name in names {
            if !name.starts_with(SESSION_PREFIX) {
                continue;
            }
            let Ok(Some(json)) = self.vault.get_secret(tenant, &name).await else {
                continue;
            };
            let Ok(session) = serde_json::from_str::<Session>(&json) else {
                continue;
            };
            let on_disk = self.chunks.bytes_on_disk(tenant, session.item).await;
            open.count += 1;
            open.declared = open.declared.saturating_add(session.size);
            open.remaining = open
                .remaining
                .saturating_add(session.size.saturating_sub(on_disk));
        }
        open
    }

    /// What the workspace's open uploads still owe the disk.
    pub(crate) async fn owed_by_open_uploads(&self, tenant: TenantId) -> u64 {
        self.open_uploads(tenant).await.remaining
    }

    /// Puts the parts together into an item, once every part is stored. A video becomes an
    /// item whose bytes are the stored chunks (nothing is copied); any other file must be within
    /// the per-file limit and is stored as a one-request upload would be. The text is read later,
    /// as for any upload (`extract`).
    pub async fn complete_upload(
        &self,
        ctx: &TenantCtx,
        id: UploadId,
        now: DateTime<Utc>,
    ) -> Result<Uploaded, UploadError> {
        let session = self.session(ctx, id, now).await?;
        let tenant = ctx.tenant();
        let state = self.state_of(tenant, id, &session).await;
        if !state.missing.is_empty() {
            return Err(UploadError::Incomplete {
                missing: state.missing,
            });
        }
        let first = self
            .chunks
            .get(&self.vault, tenant, session.item, Part::Chunk(0))
            .await?
            .ok_or(FilesError::ContentGone)?;
        let labels = session.labels()?;
        let video =
            media_kind(session.declared.as_deref(), &first).filter(|d| d.kind == Kind::Video);
        drop(first);

        let Some(detected) = video else {
            // Not a video: within the per-file limit, stored the usual way.
            let limit = self.limits.max_bytes as u64;
            if session.size > limit {
                self.drop_session(tenant, id, &session, now).await;
                return Err(too_large(session.size, limit).into());
            }
            // Sealed as one vault secret it takes about twice its size for a moment.
            self.check_space_alone(session.size.saturating_mul(2))?;
            let bytes = self
                .load_chunked(tenant, session.item, session.size)
                .await?
                .ok_or(FilesError::ContentGone)?;
            let uploaded = self
                .upload(
                    ctx,
                    Upload {
                        name: session.name.clone(),
                        declared_mime: session.declared.clone(),
                        bytes,
                        placement: session.placement,
                        labels,
                        now,
                    },
                )
                .await?;
            self.drop_session(tenant, id, &session, now).await;
            return Ok(uploaded);
        };

        let cap = self.video_cap(ctx).await?;
        if session.size > cap {
            self.drop_session(tenant, id, &session, now).await;
            return Err(too_large(session.size, cap).into());
        }
        // The same checks as at the start: the place, the right to write and the labels may
        // have changed while the parts came in.
        let person = person_of(ctx)?;
        let view = self
            .graph
            .view(ctx, &Ref::main())
            .await
            .map_err(FilesError::from)?;
        let plan = self.plan(&view, person, &session.placement).await?;
        self.check_write(view.principal(), &plan)?;
        self.require_labels_held(view.principal(), &labels)?;

        let mut mac = self.dedupe_mac(tenant).await?;
        for n in 0..session.size.div_ceil(CHUNK) {
            let chunk = self
                .chunks
                .get(&self.vault, tenant, session.item, Part::Chunk(n))
                .await?
                .ok_or(FilesError::ContentGone)?;
            mac.update(&chunk);
        }
        let hash = hex::encode(mac.finalize().into_bytes());
        if !plan.ids.is_empty()
            && plan.ensure_team.is_none()
            && let Some(existing) = self.find_duplicate(&view, &hash, &plan.ids).await?
        {
            self.drop_session(tenant, id, &session, now).await;
            return Ok(Uploaded {
                item: existing,
                duplicate: true,
            });
        }
        let item = Item {
            id: session.item,
            document: ko_kernel::DocumentId::new(),
            title: crate::files::clean_name(&session.name),
            mime: detected.mime,
            size: session.size,
            uploader: person,
            placement: session.placement,
            labels,
            extraction: Extraction::Pending,
            sources: Vec::new(),
            uploaded_at: now,
            entry: None,
        };
        let item = retry(|| self.write_upload(ctx, person, &item, &hash, &plan, now, true)).await?;
        // The parts are the item's bytes now: only the record of the upload goes.
        let _ = self.vault.delete_secret(tenant, &secret_name(id)).await;
        Ok(Uploaded {
            item,
            duplicate: false,
        })
    }
}

fn too_large(size: u64, limit: u64) -> FilesError {
    FilesError::TooLarge {
        size: usize::try_from(size).unwrap_or(usize::MAX),
        limit: usize::try_from(limit).unwrap_or(usize::MAX),
    }
}
