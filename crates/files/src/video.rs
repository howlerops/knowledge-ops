//! Video in the vault (spec 0214): stored as sealed chunks, read in ranges, transcribed with a
//! time on each paragraph, key frames taken (and described only when the workspace asks).
//!
//! The item's text is the transcript, one paragraph per stretch of speech, each starting with
//! the time it was said: `[12:40] We agreed the budget ...`. The text is stored like any other
//! file's (sealed `Source`s chunked at paragraph breaks), so every source starts with a time,
//! search snippets carry the time of the paragraph they come from, and the quoted text an answer
//! reads has the times in it. [`Files::media`] gives the same paragraphs with start and end
//! times for the player.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ko_kernel::{TenantCtx, TenantId};
use ko_models::{ModelError, ProviderInfo, TranscriptSegment};
use serde::{Deserialize, Serialize};

use crate::chunks::{CHUNK, Part};
use crate::error::FilesError;
use crate::files::{Files, Outcome, is_admin, person_of};
use crate::item::{MediaMeta, Stored};
use crate::media::{
    self, MAX_VIDEO_CAP, MediaConfig, MediaSettings, TimedParagraph, Workdir, begin_media_job,
    format_time, lane,
};
use crate::parse;
use crate::types::{Item, ItemId};

const SETTINGS_SECRET: &str = "files:media-settings";
/// A paragraph of a transcript spans at most this long ...
const PARAGRAPH_SPAN_MS: u64 = 30_000;
/// ... and this many characters, and a pause this long starts a new one.
const PARAGRAPH_CHARS: usize = 500;
const PARAGRAPH_PAUSE_MS: u64 = 3_000;

/// Describes what a key frame shows (a vision model). Called only when the workspace turned on
/// "describe what's on screen" ([`MediaSettings::describe_frames`]).
#[async_trait]
pub trait FrameDescriber: Send + Sync {
    /// Who answers: a regulated workspace's frames go only to a provider that is self-hosted or
    /// covered by an agreement, as its audio does.
    fn info(&self) -> ProviderInfo;
    /// One or two sentences on what the JPEG shows.
    async fn describe(&self, jpeg: &[u8]) -> Result<String, ModelError>;
}

/// A key frame of a video.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameInfo {
    /// For [`Files::frame`].
    pub index: u32,
    pub at_ms: u64,
}

/// What reading a video found, for the player.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaInfo {
    pub duration_ms: u64,
    pub has_audio: bool,
    pub frames: Vec<FrameInfo>,
    /// The frames were described ("describe what's on screen" was on).
    pub described: bool,
    /// The video's text as timed paragraphs (empty until it is read, or when nothing was said).
    pub transcript: Vec<TimedParagraph>,
}

/// The bytes of an item the caller could read when it was opened, read in ranges. A video is read
/// chunk by chunk from the media volume; anything else is read once (it is under the per-file
/// limit) and sliced.
pub struct ContentReader {
    files: Files,
    tenant: TenantId,
    item: Item,
    len: u64,
    whole: Option<Arc<Vec<u8>>>,
}

impl std::fmt::Debug for ContentReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContentReader")
            .field("item", &self.item.id)
            .field("len", &self.len)
            .finish_non_exhaustive()
    }
}

impl ContentReader {
    pub fn item(&self) -> &Item {
        &self.item
    }

    /// The length of the content in bytes.
    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Bytes `start..end` (clamped to the content). Reads only the chunks the range touches.
    pub async fn read(&self, start: u64, end: u64) -> Result<Vec<u8>, FilesError> {
        let end = end.min(self.len);
        if start >= end {
            return Ok(Vec::new());
        }
        if let Some(whole) = &self.whole {
            let (s, e) = (to_usize(start)?, to_usize(end)?);
            return Ok(whole[s..e].to_vec());
        }
        let mut out = Vec::with_capacity(to_usize(end - start)?);
        let mut n = start / CHUNK;
        while n * CHUNK < end {
            let chunk = self
                .files
                .chunks
                .get(&self.files.vault, self.tenant, self.item.id, Part::Chunk(n))
                .await?
                .ok_or(FilesError::ContentGone)?;
            let base = n * CHUNK;
            let from = to_usize(start.max(base) - base)?;
            let to = to_usize((end.min(base + CHUNK) - base).min(chunk.len() as u64))?;
            if from < to {
                out.extend_from_slice(&chunk[from..to]);
            }
            n += 1;
        }
        Ok(out)
    }
}

fn to_usize(n: u64) -> Result<usize, FilesError> {
    usize::try_from(n).map_err(|_| FilesError::Corrupt("offset".to_owned()))
}

fn chunk_count(size: u64) -> u64 {
    size.div_ceil(CHUNK)
}

/// Room a video read needs on top of its copy: one part of sound (10 minutes of 16 kHz mono
/// WAV is about 19 MB) and the key frames (60 small JPEGs), with a margin.
const MEDIA_WORK_BYTES: u64 = 64 * 1024 * 1024;

/// Why a video was not read when the disk was too full for its temporary copy.
const NO_SPACE_TO_READ: &str =
    "there was not enough free space to read this file; delete some files, then upload it again";

/// What reading a video or long audio came to.
pub(crate) struct MediaRead {
    pub outcome: Outcome,
    pub meta: Option<MediaMeta>,
    /// With a retry: the failures of the part that failed, in a row (spec 0216).
    pub failures: Option<u32>,
}

impl MediaRead {
    fn done(outcome: Outcome, meta: Option<MediaMeta>) -> Self {
        Self {
            outcome,
            meta,
            failures: None,
        }
    }
}

/// One timed piece of a transcript, as kept in the progress record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Seg {
    s: u64,
    e: u64,
    t: String,
}

impl From<TranscriptSegment> for Seg {
    fn from(x: TranscriptSegment) -> Self {
        Self {
            s: x.start_ms,
            e: x.end_ms,
            t: x.text,
        }
    }
}

impl From<&Seg> for TranscriptSegment {
    fn from(x: &Seg) -> Self {
        Self {
            start_ms: x.s,
            end_ms: x.e,
            text: x.t.clone(),
        }
    }
}

/// How far reading an item in parts has come (spec 0216). Sealed beside the item's chunks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Progress {
    v: u8,
    /// The part length it was made with, and the length of the recording.
    part_ms: u64,
    duration_ms: u64,
    /// The first part not transcribed yet.
    next_part: u32,
    segments: Vec<Seg>,
    #[serde(default)]
    language: String,
    /// The times of the key frames stored (`Part::Frame(i)`), once they are taken.
    #[serde(default)]
    frames: Option<Vec<u64>>,
    /// The part that failed last, and how many times in a row with no part done since.
    #[serde(default)]
    fail_part: u32,
    #[serde(default)]
    fail_count: u32,
}

impl Progress {
    fn fresh(part_ms: u64, duration_ms: u64) -> Self {
        Self {
            v: 1,
            part_ms,
            duration_ms,
            next_part: 0,
            segments: Vec::new(),
            language: String::new(),
            frames: None,
            fail_part: 0,
            fail_count: 0,
        }
    }

    /// Part `n` failed: its failures in a row.
    fn failed_at(&mut self, n: u32) -> u32 {
        if self.fail_count > 0 && self.fail_part == n {
            self.fail_count += 1;
        } else {
            self.fail_part = n;
            self.fail_count = 1;
        }
        self.fail_count
    }

    /// Part `n` is transcribed.
    fn part_done(&mut self, n: u32) {
        self.next_part = n + 1;
        self.fail_count = 0;
    }
}

impl Files {
    /// Where videos live and how `ffmpeg` runs. By default from the environment
    /// ([`MediaConfig::from_env`]).
    pub fn with_media(mut self, config: MediaConfig) -> Self {
        self.chunks = crate::chunks::ChunkStore::new(config.blobs());
        self.media = config;
        self
    }

    /// The vision model that describes key frames when a workspace turns that on.
    pub fn with_frame_describer(mut self, describer: Arc<dyn FrameDescriber>) -> Self {
        self.describer = Some(describer);
        self
    }

    pub fn media_config(&self) -> &MediaConfig {
        &self.media
    }

    /// The workspace's video settings. Anyone in the workspace may read them.
    pub async fn media_settings(&self, ctx: &TenantCtx) -> Result<MediaSettings, FilesError> {
        let Some(json) = self.vault.get_secret(ctx.tenant(), SETTINGS_SECRET).await? else {
            return Ok(MediaSettings::default());
        };
        serde_json::from_str(&json).map_err(|_| FilesError::Corrupt("media settings".to_owned()))
    }

    /// Replaces the workspace's video settings. Admins only (`NotUploader` otherwise, the
    /// crate's "not yours to change"); a cap outside 1 MB to 20 GB is `TooLarge`.
    pub async fn set_media_settings(
        &self,
        ctx: &TenantCtx,
        settings: MediaSettings,
    ) -> Result<MediaSettings, FilesError> {
        person_of(ctx)?;
        let view = self.graph.view(ctx, &ko_store::Ref::main()).await?;
        if !is_admin(view.principal()) {
            return Err(FilesError::NotUploader);
        }
        if let Some(cap) = settings.max_video_bytes
            && !(1024 * 1024..=MAX_VIDEO_CAP).contains(&cap)
        {
            return Err(FilesError::TooLarge {
                size: usize::try_from(cap).unwrap_or(usize::MAX),
                limit: usize::try_from(MAX_VIDEO_CAP).unwrap_or(usize::MAX),
            });
        }
        let json = serde_json::to_string(&settings)
            .map_err(|_| FilesError::Corrupt("media settings".to_owned()))?;
        self.vault
            .put_secret(ctx.tenant(), SETTINGS_SECRET, &json)
            .await?;
        Ok(settings)
    }

    /// The largest video the workspace keeps.
    pub async fn video_cap(&self, ctx: &TenantCtx) -> Result<u64, FilesError> {
        Ok(self
            .media_settings(ctx)
            .await?
            .max_video_bytes
            .unwrap_or(self.media.max_video_bytes))
    }

    /// The largest file of any kind an upload may bring: the per-file limit, or the video cap
    /// when that is larger (whether it is a video is known once the bytes are read).
    pub async fn upload_limit(&self, ctx: &TenantCtx) -> Result<u64, FilesError> {
        Ok(self.video_cap(ctx).await?.max(self.limits.max_bytes as u64))
    }

    /// Opens an item's bytes for reading in ranges. The access check is made here, once; the
    /// reader then serves what the caller could read when it was opened.
    pub async fn reader(&self, ctx: &TenantCtx, id: ItemId) -> Result<ContentReader, FilesError> {
        let (stored, _) = self.read(ctx, id).await?;
        let tenant = ctx.tenant();
        if stored.chunked {
            if !self.chunks.any(tenant, id).await {
                return Err(FilesError::ContentGone);
            }
            return Ok(ContentReader {
                files: self.clone(),
                tenant,
                len: stored.item.size,
                item: stored.item,
                whole: None,
            });
        }
        let bytes = self.download(ctx, id).await?;
        Ok(ContentReader {
            files: self.clone(),
            tenant,
            len: bytes.len() as u64,
            item: stored.item,
            whole: Some(Arc::new(bytes)),
        })
    }

    /// What reading a video found: length, key frames and the timed transcript. `None` for an
    /// item that is not a video or has not been read yet.
    pub async fn media(
        &self,
        ctx: &TenantCtx,
        id: ItemId,
    ) -> Result<Option<MediaInfo>, FilesError> {
        let (stored, _) = self.read(ctx, id).await?;
        let Some(meta) = stored.media else {
            return Ok(None);
        };
        let text = self.text(ctx, id).await?.unwrap_or_default();
        Ok(Some(MediaInfo {
            duration_ms: meta.duration_ms,
            has_audio: meta.has_audio,
            frames: meta
                .frames
                .iter()
                .enumerate()
                .map(|(i, at_ms)| FrameInfo {
                    index: u32::try_from(i).unwrap_or(u32::MAX),
                    at_ms: *at_ms,
                })
                .collect(),
            described: meta.described,
            transcript: media::timed_paragraphs(&text, meta.duration_ms),
        }))
    }

    /// Key frame `index` of a video, a JPEG. `ContentGone` when there is no such frame.
    pub async fn frame(
        &self,
        ctx: &TenantCtx,
        id: ItemId,
        index: u32,
    ) -> Result<Vec<u8>, FilesError> {
        let (stored, _) = self.read(ctx, id).await?;
        let count = stored.media.map(|m| m.frames.len()).unwrap_or(0);
        if index as usize >= count {
            return Err(FilesError::ContentGone);
        }
        self.chunks
            .get(&self.vault, ctx.tenant(), id, Part::Frame(u64::from(index)))
            .await?
            .ok_or(FilesError::ContentGone)
    }

    // ---- storing ------------------------------------------------------------------------

    /// Seals a video's bytes as chunks on the media volume.
    pub(crate) async fn store_video(
        &self,
        tenant: TenantId,
        id: ItemId,
        bytes: &[u8],
    ) -> Result<(), FilesError> {
        for (n, piece) in bytes.chunks(CHUNK as usize).enumerate() {
            self.chunks
                .put(&self.vault, tenant, id, Part::Chunk(n as u64), piece)
                .await?;
        }
        Ok(())
    }

    /// A chunked item's bytes, whole (`download`). Avoid for large videos: use [`Files::reader`].
    pub(crate) async fn load_chunked(
        &self,
        tenant: TenantId,
        id: ItemId,
        size: u64,
    ) -> Result<Option<Vec<u8>>, FilesError> {
        let mut out = Vec::with_capacity(to_usize(size)?);
        for n in 0..chunk_count(size) {
            match self
                .chunks
                .get(&self.vault, tenant, id, Part::Chunk(n))
                .await?
            {
                Some(c) => out.extend_from_slice(&c),
                None => return Ok(None),
            }
        }
        Ok(Some(out))
    }

    /// Writes the plaintext of an item to `path` (a file in a job directory), a chunk at a time.
    async fn write_plain(
        &self,
        tenant: TenantId,
        stored: &Stored,
        path: &std::path::Path,
    ) -> Result<(), FilesError> {
        use tokio::io::AsyncWriteExt;
        let io = |e: std::io::Error| FilesError::Corrupt(format!("video copy: {:?}", e.kind()));
        let mut opts = tokio::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        opts.mode(0o600);
        let mut file = opts.open(path).await.map_err(io)?;
        let id = stored.item.id;
        if stored.chunked {
            for n in 0..chunk_count(stored.item.size) {
                let chunk = self
                    .chunks
                    .get(&self.vault, tenant, id, Part::Chunk(n))
                    .await?
                    .ok_or(FilesError::ContentGone)?;
                file.write_all(&chunk).await.map_err(io)?;
            }
        } else {
            let bytes = self
                .load_bytes(tenant, id)
                .await?
                .ok_or(FilesError::ContentGone)?;
            file.write_all(&bytes).await.map_err(io)?;
        }
        file.flush().await.map_err(io)?;
        Ok(())
    }

    // ---- reading a video ----------------------------------------------------------------

    /// Reads a video (or, with `audio_only`, an audio file): its length, key frames, and the
    /// transcript of its sound in parts. The outcome is recorded by the caller; the key frames
    /// are already stored when this returns. An error means the job should be tried again (the
    /// bytes could not be read).
    ///
    /// Spec 0216: progress is kept after every part (sealed under the item's own key beside its
    /// chunks), so a job that is cut, or one whose part fails, resumes at the first part not
    /// done. The temporary plaintext copy the parts are cut from is in a job directory removed
    /// on every path, and is refused when it would leave the data volume under its floor.
    ///
    /// `audio_only`: `Ok(None)` when the audio is no longer than one part, or cannot be probed
    /// (the caller then sends it to speech-to-text whole, as before).
    pub(crate) async fn read_media(
        &self,
        ctx: &TenantCtx,
        stored: &Stored,
        audio_only: bool,
    ) -> Result<Option<MediaRead>, FilesError> {
        let _job = begin_media_job();
        let _turn = lane()
            .acquire()
            .await
            .map_err(|_| FilesError::Corrupt("video lane closed".to_owned()))?;
        let tenant = ctx.tenant();
        let id = stored.item.id;
        // The copy, one part of sound and the frames must fit above the floor.
        if let Err(no) = self
            .check_space(ctx, stored.item.size.saturating_add(MEDIA_WORK_BYTES))
            .await
        {
            tracing::warn!(
                needed = no.needed,
                available = no.available,
                floor = no.floor,
                "not enough free space to read a video"
            );
            return Ok(Some(MediaRead::done(
                Outcome::Failed(NO_SPACE_TO_READ.to_owned()),
                None,
            )));
        }
        let work = match Workdir::new(&self.media).await {
            Ok(w) => w,
            Err(e) => {
                tracing::warn!(kind = ?e.kind(), "no job directory for a video");
                return Err(FilesError::Corrupt("the video job directory".to_owned()));
            }
        };
        let source = work.path().join("video");
        self.write_plain(tenant, stored, &source).await?;

        let probe = match media::probe(&self.media, &source).await {
            Ok(p) => p,
            Err(_) if audio_only => return Ok(None),
            Err(f) => return Ok(Some(MediaRead::done(Outcome::Failed(f.0), None))),
        };
        let part = self.media.part.max(Duration::from_secs(1));
        if audio_only && (probe.duration <= part || !probe.has_audio) {
            return Ok(None);
        }
        let duration_ms = u64::try_from(probe.duration.as_millis()).unwrap_or(u64::MAX);
        let part_ms = u64::try_from(part.as_millis()).unwrap_or(u64::MAX);
        let mut meta = MediaMeta {
            duration_ms,
            has_audio: probe.has_audio,
            frames: Vec::new(),
            described: false,
        };
        // An audio file keeps no media record: it has no frames and no player of its own.
        let keep = |meta: MediaMeta| (!audio_only).then_some(meta);
        if probe.duration > self.media.max_duration {
            let why = format!(
                "the {} is longer than the {} hour limit",
                if audio_only { "recording" } else { "video" },
                self.media.max_duration.as_secs().div_ceil(3600)
            );
            return Ok(Some(MediaRead::done(Outcome::Failed(why), keep(meta))));
        }

        // Where an earlier attempt stopped. A record made with other part lengths (the setting
        // changed) or for another length is started again.
        let mut progress = match self.load_progress(tenant, id).await? {
            Some(p) if p.part_ms == part_ms && p.duration_ms == duration_ms => p,
            _ => Progress::fresh(part_ms, duration_ms),
        };

        // Key frames, once. A video whose pictures cannot be read still has its sound read.
        if progress.frames.is_none() {
            let mut times = Vec::new();
            if probe.has_video && !audio_only {
                let dir = work.path().join("frames");
                let mut frame_files = Vec::new();
                if media::create_private_dir(&dir).is_ok() {
                    match media::key_frames(&self.media, &source, &dir).await {
                        Ok(frames) => frame_files = frames,
                        Err(f) => tracing::warn!(why = %f.0, "no key frames for a video"),
                    }
                }
                for f in &frame_files {
                    let Ok(jpeg) = tokio::fs::read(&f.path).await else {
                        continue;
                    };
                    self.chunks
                        .put(
                            &self.vault,
                            tenant,
                            id,
                            Part::Frame(times.len() as u64),
                            &jpeg,
                        )
                        .await?;
                    times.push(f.at_ms);
                }
            }
            progress.frames = Some(times);
            self.save_progress(tenant, id, &progress).await?;
        }
        meta.frames = progress.frames.clone().unwrap_or_default();

        // The sound, part by part, from the first part not done.
        let mut no_text_why: Option<String> = None;
        if !probe.has_audio {
            no_text_why = Some("the video has no sound".to_owned());
        } else if let Some(why) = self.stt_refusal() {
            no_text_why = Some(why);
        } else if let Some(stt) = self.stt.clone() {
            loop {
                let start = part.saturating_mul(progress.next_part);
                if start >= probe.duration {
                    break;
                }
                let len = part.min(probe.duration - start);
                let n = progress.next_part;
                let wav = work.path().join(format!("part-{n}.wav"));
                if let Err(f) = media::audio_part(&self.media, &source, start, len, &wav).await {
                    return Ok(Some(MediaRead::done(Outcome::Failed(f.0), keep(meta))));
                }
                let audio = tokio::fs::read(&wav).await.unwrap_or_default();
                let _ = tokio::fs::remove_file(&wav).await;
                // A WAV header alone (44 bytes) is no sound.
                if audio.len() > 44 {
                    let offset = u64::try_from(start.as_millis()).unwrap_or(u64::MAX);
                    let part_end =
                        offset.saturating_add(u64::try_from(len.as_millis()).unwrap_or(u64::MAX));
                    match stt.transcribe(&audio, "audio/wav", None).await {
                        Ok(t) => {
                            if progress.language.is_empty() && !t.language.trim().is_empty() {
                                progress.language = t.language.trim().to_owned();
                            }
                            progress.segments.extend(
                                offset_segments(&t.segments, &t.text, offset, part_end)
                                    .into_iter()
                                    .map(Seg::from),
                            );
                        }
                        Err(e) => {
                            if let Some(why) = crate::files::permanent_stt_failure(&e) {
                                return Ok(Some(MediaRead::done(Outcome::Failed(why), keep(meta))));
                            }
                            // This part again next time; three failures of one part in a row,
                            // with no part done between them, fail the item.
                            let failures = progress.failed_at(n);
                            self.save_progress(tenant, id, &progress).await?;
                            return Ok(Some(MediaRead {
                                outcome: Outcome::Retry,
                                meta: keep(meta),
                                failures: Some(failures),
                            }));
                        }
                    }
                }
                drop(audio);
                progress.part_done(n);
                self.save_progress(tenant, id, &progress).await?;
            }
        }

        // What is on screen, only when the workspace asked for it.
        let mut described: Vec<(u64, String)> = Vec::new();
        if !meta.frames.is_empty()
            && self.media_settings(ctx).await?.describe_frames
            && let Some(describer) = self.describer_allowed()
        {
            meta.described = true;
            for (i, at_ms) in meta.frames.iter().enumerate() {
                let Some(jpeg) = self
                    .chunks
                    .get(&self.vault, tenant, id, Part::Frame(i as u64))
                    .await?
                else {
                    continue;
                };
                match describer.describe(&jpeg).await {
                    Ok(text) => {
                        let text = one_line(&text);
                        if !text.is_empty() {
                            described.push((*at_ms, format!("On screen: {text}")));
                        }
                    }
                    Err(_) => tracing::warn!("a key frame could not be described"),
                }
            }
        }

        let segments: Vec<TranscriptSegment> = progress
            .segments
            .iter()
            .map(TranscriptSegment::from)
            .collect();
        let mut paras = paragraphs(&segments);
        paras.extend(described);
        paras.sort_by_key(|(at, _)| *at);
        let text = paras
            .iter()
            .map(|(at, t)| format!("[{}] {t}", format_time(*at)))
            .collect::<Vec<_>>()
            .join("\n\n");
        if text.is_empty() {
            let why = no_text_why.unwrap_or_else(|| {
                if audio_only {
                    "nothing could be heard in the recording".to_owned()
                } else {
                    "nothing could be heard in the video".to_owned()
                }
            });
            return Ok(Some(MediaRead::done(Outcome::NoText(why), keep(meta))));
        }
        if text.len() > self.limits.max_text_bytes {
            return Ok(Some(MediaRead::done(
                Outcome::Failed("the transcript is longer than the limit".to_owned()),
                keep(meta),
            )));
        }
        let language = if progress.language.is_empty() {
            "und".to_owned()
        } else {
            progress.language.clone()
        };
        Ok(Some(MediaRead::done(
            Outcome::Text { text, language },
            keep(meta),
        )))
    }

    /// The progress of reading an item in parts, if an earlier attempt left one.
    async fn load_progress(
        &self,
        tenant: TenantId,
        id: ItemId,
    ) -> Result<Option<Progress>, FilesError> {
        let Some(raw) = self
            .chunks
            .get(&self.vault, tenant, id, Part::Progress)
            .await?
        else {
            return Ok(None);
        };
        // A record that does not decode is started again, not an error.
        Ok(serde_json::from_slice(&raw).ok())
    }

    /// Keeps the progress, sealed under the item's own key: after an erasure (the key is
    /// shredded) it can be neither written nor read.
    async fn save_progress(
        &self,
        tenant: TenantId,
        id: ItemId,
        progress: &Progress,
    ) -> Result<(), FilesError> {
        let raw = serde_json::to_vec(progress)
            .map_err(|_| FilesError::Corrupt("reading progress".to_owned()))?;
        self.chunks
            .put(&self.vault, tenant, id, Part::Progress, &raw)
            .await
    }

    /// The vision model, when there is one this workspace may send frames to.
    fn describer_allowed(&self) -> Option<Arc<dyn FrameDescriber>> {
        let d = self.describer.clone()?;
        let info = d.info();
        if self.regulated && !(info.self_hosted || info.covered_by_agreement) {
            return None;
        }
        Some(d)
    }
}

/// A part's segments moved to the video's clock. A provider that gives no segments gives one
/// for the whole part.
fn offset_segments(
    segments: &[TranscriptSegment],
    text: &str,
    offset: u64,
    part_end: u64,
) -> Vec<TranscriptSegment> {
    if segments.is_empty() {
        let text = one_line(text);
        if text.is_empty() {
            return Vec::new();
        }
        return vec![TranscriptSegment {
            start_ms: offset,
            end_ms: part_end,
            text,
        }];
    }
    segments
        .iter()
        .filter_map(|s| {
            let text = one_line(&s.text);
            if text.is_empty() {
                return None;
            }
            let start_ms = offset.saturating_add(s.start_ms).min(part_end);
            let end_ms = offset
                .saturating_add(s.end_ms)
                .clamp(start_ms, part_end.max(start_ms));
            Some(TranscriptSegment {
                start_ms,
                end_ms,
                text,
            })
        })
        .collect()
}

/// Text on one line: control characters dropped, white space collapsed.
fn one_line(text: &str) -> String {
    parse::tidy(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Segments grouped into paragraphs: a new one after [`PARAGRAPH_SPAN_MS`], at
/// [`PARAGRAPH_CHARS`] or after a pause of [`PARAGRAPH_PAUSE_MS`]. Each with its start.
fn paragraphs(segments: &[TranscriptSegment]) -> Vec<(u64, String)> {
    let mut sorted: Vec<&TranscriptSegment> = segments.iter().collect();
    sorted.sort_by_key(|s| s.start_ms);
    let mut out: Vec<(u64, String)> = Vec::new();
    let mut last_end = 0u64;
    for s in sorted {
        let fresh = match out.last() {
            None => true,
            Some((start, text)) => {
                s.start_ms.saturating_sub(*start) >= PARAGRAPH_SPAN_MS
                    || text.len() >= PARAGRAPH_CHARS
                    || s.start_ms.saturating_sub(last_end) >= PARAGRAPH_PAUSE_MS
            }
        };
        match out.last_mut() {
            Some((_, text)) if !fresh => {
                text.push(' ');
                text.push_str(&s.text);
            }
            _ => out.push((s.start_ms, s.text.clone())),
        }
        last_end = s.end_ms.max(last_end);
    }
    out
}

/// Settings shown to people (the API's `GET /v1/files/media-settings`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaLimits {
    pub max_video_bytes: u64,
    pub describe_frames: bool,
    /// Whether this server can describe frames at all (a vision model is set up).
    pub can_describe: bool,
    pub part_bytes: u64,
}

impl Files {
    /// What the workspace's video settings come to on this server.
    pub async fn media_limits(&self, ctx: &TenantCtx) -> Result<MediaLimits, FilesError> {
        let s = self.media_settings(ctx).await?;
        Ok(MediaLimits {
            max_video_bytes: s.max_video_bytes.unwrap_or(self.media.max_video_bytes),
            describe_frames: s.describe_frames,
            can_describe: self.describer.is_some(),
            part_bytes: crate::uploads::PART_BYTES,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(start_ms: u64, end_ms: u64, text: &str) -> TranscriptSegment {
        TranscriptSegment {
            start_ms,
            end_ms,
            text: text.to_owned(),
        }
    }

    #[test]
    fn segments_move_to_the_videos_clock() {
        let moved = offset_segments(&[seg(1_000, 2_000, " hi ")], "hi", 600_000, 1_200_000);
        assert_eq!(moved, vec![seg(601_000, 602_000, "hi")]);
        // No segments: one for the whole part.
        let whole = offset_segments(&[], "all of it", 600_000, 1_200_000);
        assert_eq!(whole, vec![seg(600_000, 1_200_000, "all of it")]);
        assert!(offset_segments(&[], "  ", 0, 10).is_empty());
    }

    #[test]
    fn paragraphs_break_at_pauses_and_spans() {
        let p = paragraphs(&[
            seg(0, 1_000, "a"),
            seg(1_000, 2_000, "b"),
            seg(10_000, 11_000, "c"),
            seg(11_000, 45_000, "d"),
            seg(45_000, 46_000, "e"),
        ]);
        assert_eq!(
            p,
            vec![
                (0, "a b".to_owned()),
                (10_000, "c d".to_owned()),
                (45_000, "e".to_owned()),
            ]
        );
    }
}
