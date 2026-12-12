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

    /// Reads a video: its length, key frames, and the transcript of its sound in parts. The
    /// outcome is recorded by the caller; the key frames are already stored when this returns.
    /// An error means the job should be tried again (the bytes could not be read).
    pub(crate) async fn read_video(
        &self,
        ctx: &TenantCtx,
        stored: &Stored,
    ) -> Result<(Outcome, Option<MediaMeta>), FilesError> {
        let _job = begin_media_job();
        let _turn = lane()
            .acquire()
            .await
            .map_err(|_| FilesError::Corrupt("video lane closed".to_owned()))?;
        let tenant = ctx.tenant();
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
            Err(f) => return Ok((Outcome::Failed(f.0), None)),
        };
        let duration_ms = u64::try_from(probe.duration.as_millis()).unwrap_or(u64::MAX);
        let mut meta = MediaMeta {
            duration_ms,
            has_audio: probe.has_audio,
            frames: Vec::new(),
            described: false,
        };
        if probe.duration > self.media.max_duration {
            let why = format!(
                "the video is longer than the {} hour limit",
                self.media.max_duration.as_secs().div_ceil(3600)
            );
            return Ok((Outcome::Failed(why), Some(meta)));
        }

        // Key frames. A video whose pictures cannot be read still has its sound read.
        let mut frame_files = Vec::new();
        if probe.has_video {
            let dir = work.path().join("frames");
            if media::create_private_dir(&dir).is_ok() {
                match media::key_frames(&self.media, &source, &dir).await {
                    Ok(frames) => frame_files = frames,
                    Err(f) => tracing::warn!(why = %f.0, "no key frames for a video"),
                }
            }
        }
        let mut jpegs = Vec::new();
        for (i, f) in frame_files.iter().enumerate() {
            let Ok(jpeg) = tokio::fs::read(&f.path).await else {
                continue;
            };
            self.chunks
                .put(
                    &self.vault,
                    tenant,
                    stored.item.id,
                    Part::Frame(i as u64),
                    &jpeg,
                )
                .await?;
            meta.frames.push(f.at_ms);
            jpegs.push((f.at_ms, jpeg));
        }

        // The sound, part by part.
        let mut segments: Vec<TranscriptSegment> = Vec::new();
        let mut language = String::new();
        let mut no_text_why: Option<String> = None;
        if !probe.has_audio {
            no_text_why = Some("the video has no sound".to_owned());
        } else if let Some(why) = self.stt_refusal() {
            no_text_why = Some(why);
        } else if let Some(stt) = self.stt.clone() {
            let part = self.media.part.max(Duration::from_secs(1));
            let mut start = Duration::ZERO;
            let mut n = 0u32;
            while start < probe.duration {
                let len = part.min(probe.duration - start);
                let wav = work.path().join(format!("part-{n}.wav"));
                if let Err(f) = media::audio_part(&self.media, &source, start, len, &wav).await {
                    return Ok((Outcome::Failed(f.0), Some(meta)));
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
                            if language.is_empty() && !t.language.trim().is_empty() {
                                language = t.language.trim().to_owned();
                            }
                            segments.extend(offset_segments(
                                &t.segments,
                                &t.text,
                                offset,
                                part_end,
                            ));
                        }
                        Err(_) => return Ok((Outcome::Retry, Some(meta))),
                    }
                }
                drop(audio);
                start += len;
                n += 1;
            }
        }

        // What is on screen, only when the workspace asked for it.
        let mut described: Vec<(u64, String)> = Vec::new();
        if !jpegs.is_empty()
            && self.media_settings(ctx).await?.describe_frames
            && let Some(describer) = self.describer_allowed()
        {
            meta.described = true;
            for (at_ms, jpeg) in &jpegs {
                match describer.describe(jpeg).await {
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
        drop(jpegs);

        let mut paras = paragraphs(&segments);
        paras.extend(described);
        paras.sort_by_key(|(at, _)| *at);
        let text = paras
            .iter()
            .map(|(at, t)| format!("[{}] {t}", format_time(*at)))
            .collect::<Vec<_>>()
            .join("\n\n");
        if text.is_empty() {
            let why =
                no_text_why.unwrap_or_else(|| "nothing could be heard in the video".to_owned());
            return Ok((Outcome::NoText(why), Some(meta)));
        }
        if text.len() > self.limits.max_text_bytes {
            return Ok((
                Outcome::Failed("the transcript is longer than the limit".to_owned()),
                Some(meta),
            ));
        }
        let language = if language.is_empty() {
            "und".to_owned()
        } else {
            language
        };
        Ok((Outcome::Text { text, language }, Some(meta)))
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
