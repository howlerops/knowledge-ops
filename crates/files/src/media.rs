//! Video through `ffmpeg` (spec 0214): the length, the sound track in time-bounded parts, and key
//! frames at scene changes.
//!
//! `ffmpeg` runs as a child process with a deadline on every step and is killed when the step is
//! abandoned. It reads the video from a plaintext copy in a job directory under the media
//! directory's `tmp/` (the vault's volume), never from memory, and writes the parts and frames
//! there too. The job directory is removed when the job ends, whether it succeeded or not
//! ([`Workdir`]), and a job directory left by a process that died is removed by the next job.
//!
//! One video job runs at a time in a process ([`lane`]), so a 2 GB Machine holds one part of
//! audio (10 minutes of 16 kHz mono PCM, about 19 MB) and one chunk of video (4 MiB) at a time,
//! whatever the length of the video. While a job runs, [`media_jobs_running`] is above zero; the
//! server's idle exit waits for it.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Where video bytes, their key frames and the job directories live, and how `ffmpeg` is run.
#[derive(Debug, Clone)]
pub struct MediaConfig {
    /// The `ffmpeg` program (`KO_FFMPEG`, default `ffmpeg` on `PATH`).
    pub ffmpeg: PathBuf,
    /// The media directory: sealed video chunks and key frames under `blobs/`, job directories
    /// under `tmp/`. `<KO_VAULT_DIR>/media` on a server with a vault directory, so the bytes stay
    /// on the vault's volume; a directory under the system's temporary directory otherwise (a
    /// throwaway in-memory vault, whose keys die with the process anyway).
    pub dir: PathBuf,
    /// The length of one part of sound sent to speech-to-text (10 minutes).
    pub part: Duration,
    /// The default largest video a workspace may keep (`KO_VIDEO_MAX_MB`, default 500 MB). A
    /// workspace setting ([`MediaSettings::max_video_bytes`]) replaces it.
    pub max_video_bytes: u64,
    /// The longest video that is read (4 hours). A longer one is stored, marked failed.
    pub max_duration: Duration,
    /// The longest one `ffmpeg` step may run (15 minutes).
    pub step_timeout: Duration,
    /// Key frames: at most one every `frame_gap` (10 s) ...
    pub frame_gap: Duration,
    /// ... and at most `max_frames` (60) a video ...
    pub max_frames: usize,
    /// ... at a scene change scored above this (0 to 1, `ffmpeg`'s `scene`; 0.3).
    pub scene_threshold: f32,
    /// Widest key frame kept, in pixels (640).
    pub frame_width: u32,
    /// The free space the data volume keeps (`KO_MIN_FREE_MB`, default 300 MB, spec 0216): an
    /// upload, a part or a video copy that would leave less is refused before anything is
    /// written. 0 turns the check off.
    pub min_free_bytes: u64,
}

pub(crate) const DEFAULT_MAX_VIDEO_BYTES: u64 = 500 * 1024 * 1024;
/// The free space kept on the data volume unless `KO_MIN_FREE_MB` says otherwise (300 MB).
pub const DEFAULT_MIN_FREE_BYTES: u64 = 300 * 1024 * 1024;

impl MediaConfig {
    /// Defaults under `dir`.
    pub fn in_dir(dir: impl Into<PathBuf>) -> Self {
        Self {
            ffmpeg: PathBuf::from("ffmpeg"),
            dir: dir.into(),
            part: Duration::from_secs(600),
            max_video_bytes: DEFAULT_MAX_VIDEO_BYTES,
            max_duration: Duration::from_secs(4 * 3600),
            step_timeout: Duration::from_secs(15 * 60),
            frame_gap: Duration::from_secs(10),
            max_frames: 60,
            scene_threshold: 0.3,
            frame_width: 640,
            min_free_bytes: DEFAULT_MIN_FREE_BYTES,
        }
    }

    /// From the environment: `KO_VAULT_DIR` (the media directory is `<it>/media`),
    /// `KO_VIDEO_MAX_MB`, `KO_MIN_FREE_MB` and `KO_FFMPEG`. A value that does not parse is
    /// ignored (the default stands) and logged.
    pub fn from_env(get: &dyn Fn(&str) -> Option<String>) -> Self {
        let dir = match get("KO_VAULT_DIR").filter(|v| !v.trim().is_empty()) {
            Some(vault) => PathBuf::from(vault.trim()).join("media"),
            None => std::env::temp_dir().join("ko-media"),
        };
        let mut config = Self::in_dir(dir);
        if let Some(raw) = get("KO_VIDEO_MAX_MB").filter(|v| !v.trim().is_empty()) {
            match raw.trim().parse::<u64>() {
                Ok(mb) if (1..=1_000_000).contains(&mb) => {
                    config.max_video_bytes = mb * 1024 * 1024;
                }
                _ => tracing::warn!("KO_VIDEO_MAX_MB is not a whole number of megabytes; ignored"),
            }
        }
        if let Some(raw) = get("KO_MIN_FREE_MB").filter(|v| !v.trim().is_empty()) {
            match raw.trim().parse::<u64>() {
                Ok(mb) if mb <= 1_000_000_000 => config.min_free_bytes = mb * 1024 * 1024,
                _ => tracing::warn!("KO_MIN_FREE_MB is not a whole number of megabytes; ignored"),
            }
        }
        if let Some(ffmpeg) = get("KO_FFMPEG").filter(|v| !v.trim().is_empty()) {
            config.ffmpeg = PathBuf::from(ffmpeg.trim());
        }
        config
    }

    pub(crate) fn blobs(&self) -> PathBuf {
        self.dir.join("blobs")
    }

    pub(crate) fn tmp(&self) -> PathBuf {
        self.dir.join("tmp")
    }
}

impl Default for MediaConfig {
    fn default() -> Self {
        Self::from_env(&|k| std::env::var(k).ok())
    }
}

/// What a workspace decided about its videos. Kept in the tenant's vault; changed by an admin.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MediaSettings {
    /// "Describe what's on screen": each key frame is described by the vision model and the
    /// description becomes part of the video's text. Off by default, because each description
    /// is a model call (up to 60 a video).
    #[serde(default)]
    pub describe_frames: bool,
    /// The largest video this workspace keeps, in bytes. `None`: the server's default
    /// ([`MediaConfig::max_video_bytes`], 500 MB).
    #[serde(default)]
    pub max_video_bytes: Option<u64>,
}

/// The largest per-workspace video cap an admin may set (20 GB): the disk decides in practice.
pub const MAX_VIDEO_CAP: u64 = 20 * 1024 * 1024 * 1024;

// ------------------------------------------------------------------------------- job counting

static RUNNING: AtomicUsize = AtomicUsize::new(0);

/// How many video jobs this process is running now. The server's idle exit stays up while this
/// is above zero (spec 0214).
pub fn media_jobs_running() -> usize {
    RUNNING.load(Ordering::SeqCst)
}

/// Counts as a running video job until dropped (see [`media_jobs_running`]). `Files::extract`
/// holds one for the whole of a video's job, waiting for the lane included.
#[derive(Debug)]
pub struct MediaJobGuard(());

/// Starts counting a video job. Public so that a host can hold the process up for work of its
/// own on video (and so tests can).
pub fn begin_media_job() -> MediaJobGuard {
    RUNNING.fetch_add(1, Ordering::SeqCst);
    MediaJobGuard(())
}

impl Drop for MediaJobGuard {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// One video job at a time per process: what bounds memory and CPU on a small Machine.
pub(crate) fn lane() -> &'static tokio::sync::Semaphore {
    static LANE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    &LANE
}

// ------------------------------------------------------------------------------ job directory

/// A job directory under the media directory's `tmp/`, removed with everything in it when
/// dropped (success, failure, a panic or an abandoned future alike).
#[derive(Debug)]
pub(crate) struct Workdir {
    path: PathBuf,
}

const JOB_PREFIX: &str = "job-";
/// A job directory of another process older than this is left over from a crash.
const STALE_AFTER: Duration = Duration::from_secs(6 * 3600);

impl Workdir {
    /// Makes a fresh job directory, after removing what earlier jobs of this process left (none
    /// can be running: the caller holds the lane) and what dead processes left long ago.
    pub(crate) async fn new(config: &MediaConfig) -> std::io::Result<Self> {
        let tmp = config.tmp();
        let pid = std::process::id();
        let path = tmp.join(format!(
            "{JOB_PREFIX}{pid}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let made = path.clone();
        let first = !SWEPT_AT_START.swap(true, Ordering::SeqCst);
        tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            if first {
                // The first media job of this process: whatever a process that is gone left
                // behind goes now, however young (spec 0216).
                sweep_dead(&tmp, pid);
            }
            sweep(&tmp, pid);
            create_private_dir(&made)
        })
        .await
        .map_err(|_| std::io::Error::other("job directory task failed"))??;
        Ok(Self { path })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Workdir {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(kind = ?e.kind(), "a video job directory could not be removed");
        }
    }
}

/// Whether this process has swept the job directories of dead processes yet.
static SWEPT_AT_START: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The process id in a job directory's name (`job-<pid>-<uuid>`).
fn pid_of(name: &str) -> Option<u32> {
    name.strip_prefix(JOB_PREFIX)?
        .split('-')
        .next()?
        .parse()
        .ok()
}

/// Whether a process with this id is running. Read from `/proc` where there is one; elsewhere
/// every process is taken as alive (the age rule of [`sweep`] still applies).
fn alive(pid: u32) -> bool {
    let proc_dir = Path::new("/proc");
    if !proc_dir.join("self").exists() {
        return true;
    }
    proc_dir.join(pid.to_string()).exists()
}

/// Removes the job directories (each a plaintext copy of a video and its parts) that processes
/// which are no longer running left behind, whatever their age, and those older than
/// [`STALE_AFTER`]. The current process's own are kept (a job may be running). Called by the
/// first media job of a process and by the server's tick (spec 0216). Returns how many went.
pub fn sweep_media_leftovers(config: &MediaConfig) -> usize {
    sweep_dead(&config.tmp(), std::process::id())
}

fn sweep_dead(tmp: &Path, pid: u32) -> usize {
    let Ok(entries) = std::fs::read_dir(tmp) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(owner) = pid_of(name) else { continue };
        if owner == pid {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > STALE_AFTER);
        if (old || !alive(owner)) && std::fs::remove_dir_all(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Removes job directories this process left (it runs one job at a time, and the caller holds
/// the lane) and those of other processes older than [`STALE_AFTER`].
fn sweep(tmp: &Path, pid: u32) {
    let Ok(entries) = std::fs::read_dir(tmp) else {
        return;
    };
    let mine = format!("{JOB_PREFIX}{pid}-");
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.starts_with(JOB_PREFIX) {
            continue;
        }
        let stale = name.starts_with(&mine)
            || entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > STALE_AFTER);
        if stale {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// A directory only this user can read (0700), with its parents.
pub(crate) fn create_private_dir(path: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(path)
}

// --------------------------------------------------------------------------------- ffmpeg

/// Why an `ffmpeg` step gave nothing. Plain words, no path and no file content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MediaFailure(pub String);

impl MediaFailure {
    fn new(why: impl Into<String>) -> Self {
        Self(why.into())
    }
}

/// What the probe found.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Probe {
    pub duration: Duration,
    pub has_audio: bool,
    pub has_video: bool,
}

/// Runs `ffmpeg` with `args`, killed when `timeout` passes (or the future is dropped). Returns
/// whether it exited with success, and its standard error (its log).
async fn run(
    config: &MediaConfig,
    args: &[&str],
    timeout: Duration,
) -> Result<(bool, String), MediaFailure> {
    let mut cmd = tokio::process::Command::new(&config.ffmpeg);
    cmd.args(["-hide_banner", "-nostdin"])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            MediaFailure::new("videos cannot be read on this server (ffmpeg is not installed)")
        } else {
            MediaFailure::new("the video reader could not be started")
        }
    })?;
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Err(_) => Err(MediaFailure::new("reading the video took too long")),
        Ok(Err(_)) => Err(MediaFailure::new("the video reader failed")),
        Ok(Ok(out)) => Ok((
            out.status.success(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )),
    }
}

fn arg(path: &Path) -> Result<&str, MediaFailure> {
    path.to_str()
        .ok_or_else(|| MediaFailure::new("the media directory's path is not text"))
}

/// `HH:MM:SS.xx` as a duration.
fn clock(s: &str) -> Option<Duration> {
    let mut parts = s.trim().split(':');
    let h: f64 = parts.next()?.parse().ok()?;
    let m: f64 = parts.next()?.parse().ok()?;
    let sec: f64 = parts.next()?.parse().ok()?;
    let total = h * 3600.0 + m * 60.0 + sec;
    (total.is_finite() && total >= 0.0).then(|| Duration::from_secs_f64(total))
}

/// The length and the kinds of streams of `input`, from `ffmpeg -i`'s log. A container that
/// does not state its length is decoded once (sound only, or the picture) to measure it.
pub(crate) async fn probe(config: &MediaConfig, input: &Path) -> Result<Probe, MediaFailure> {
    let input = arg(input)?;
    // With no output `ffmpeg` exits with an error after printing what it found: expected.
    let (_, log) = run(config, &["-i", input], Duration::from_secs(60)).await?;
    let stream_lines: Vec<&str> = log
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("Stream #"))
        .collect();
    let has_audio = stream_lines.iter().any(|l| l.contains(": Audio:"));
    let has_video = stream_lines
        .iter()
        .any(|l| l.contains(": Video:") && !l.contains("(attached pic)"));
    if !has_audio && !has_video {
        return Err(MediaFailure::new(
            "the file holds no sound or picture that can be read",
        ));
    }
    let stated = log
        .lines()
        .find_map(|l| l.trim().strip_prefix("Duration: "))
        .and_then(|rest| rest.split(',').next())
        .and_then(clock);
    let duration = match stated {
        Some(d) if !d.is_zero() => d,
        _ => {
            // Decode to nowhere and read the last time stamp it reached.
            let map = if has_audio { "0:a:0" } else { "0:v:0" };
            let (_, log) = run(
                config,
                &["-i", input, "-map", map, "-f", "null", "-"],
                config.step_timeout,
            )
            .await?;
            log.rsplit("time=")
                .next()
                .and_then(|rest| rest.split_whitespace().next())
                .and_then(clock)
                .filter(|d| !d.is_zero())
                .ok_or_else(|| MediaFailure::new("the length of the video could not be read"))?
        }
    };
    Ok(Probe {
        duration,
        has_audio,
        has_video,
    })
}

fn secs(d: Duration) -> String {
    format!("{:.3}", d.as_secs_f64())
}

/// Writes the sound of `input` from `start` for `len` as mono 16 kHz 16-bit PCM WAV to `out`
/// (what whisper.cpp reads; 10 minutes is about 19 MB).
pub(crate) async fn audio_part(
    config: &MediaConfig,
    input: &Path,
    start: Duration,
    len: Duration,
    out: &Path,
) -> Result<(), MediaFailure> {
    let (start, len) = (secs(start), secs(len));
    let (ok, _) = run(
        config,
        &[
            "-nostats",
            "-y",
            "-ss",
            &start,
            "-i",
            arg(input)?,
            "-t",
            &len,
            "-map",
            "0:a:0",
            "-vn",
            "-ac",
            "1",
            "-ar",
            "16000",
            "-c:a",
            "pcm_s16le",
            "-f",
            "wav",
            arg(out)?,
        ],
        config.step_timeout,
    )
    .await?;
    if ok {
        Ok(())
    } else {
        Err(MediaFailure::new(
            "the sound of the video could not be read",
        ))
    }
}

/// One key frame written by [`key_frames`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FrameFile {
    pub at_ms: u64,
    pub path: PathBuf,
}

/// Takes a JPEG frame at the first picture and then at each scene change at least
/// `frame_gap` after the last one taken, at most `max_frames`, no wider than `frame_width`.
pub(crate) async fn key_frames(
    config: &MediaConfig,
    input: &Path,
    outdir: &Path,
) -> Result<Vec<FrameFile>, MediaFailure> {
    let gap = secs(config.frame_gap);
    let filter = format!(
        "select=isnan(prev_selected_t)+gte(t-prev_selected_t\\,{gap})*gt(scene\\,{:.3}),scale=min({}\\,iw):-2,showinfo",
        config.scene_threshold, config.frame_width
    );
    let pattern = outdir.join("frame-%03d.jpg");
    let max = config.max_frames.to_string();
    let (ok, log) = run(
        config,
        &[
            "-nostats",
            "-y",
            "-i",
            arg(input)?,
            "-map",
            "0:v:0",
            "-an",
            "-vf",
            &filter,
            "-fps_mode",
            "vfr",
            "-frames:v",
            &max,
            "-q:v",
            "5",
            arg(&pattern)?,
        ],
        config.step_timeout,
    )
    .await?;
    if !ok {
        return Err(MediaFailure::new(
            "the pictures of the video could not be read",
        ));
    }
    // `showinfo` logs each frame written, in order: `... n: 0 pts: 0 pts_time:12.5 ...`.
    let times: Vec<u64> = log
        .lines()
        .filter(|l| l.contains("Parsed_showinfo"))
        .filter_map(|l| {
            l.split_whitespace()
                .find_map(|w| w.strip_prefix("pts_time:"))
                .and_then(|t| t.parse::<f64>().ok())
        })
        .filter(|t| t.is_finite() && *t >= 0.0)
        .map(|t| (t * 1000.0).round() as u64)
        .collect();
    let mut frames = Vec::new();
    for (i, at_ms) in times.into_iter().enumerate().take(config.max_frames) {
        let path = outdir.join(format!("frame-{:03}.jpg", i + 1));
        if tokio::fs::try_exists(&path).await.unwrap_or(false) {
            frames.push(FrameFile { at_ms, path });
        }
    }
    Ok(frames)
}

// ------------------------------------------------------------------------------ time stamps

/// A time as the transcript writes it: `m:ss`, or `h:mm:ss` from an hour on.
pub fn format_time(ms: u64) -> String {
    let s = ms / 1000;
    let (h, m, s) = (s / 3600, (s / 60) % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// The time of a `[m:ss]` or `[h:mm:ss]` marker at the start of `text`, and the rest of it.
pub fn parse_marker(text: &str) -> Option<(u64, &str)> {
    let rest = text.strip_prefix('[')?;
    let end = rest.find(']')?;
    let inner = &rest[..end];
    let fields: Vec<&str> = inner.split(':').collect();
    if !(2..=3).contains(&fields.len())
        || fields
            .iter()
            .any(|f| f.is_empty() || f.len() > 3 || !f.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let mut secs: u64 = 0;
    for (i, f) in fields.iter().enumerate() {
        let v: u64 = f.parse().ok()?;
        // Minutes and seconds after the first field are two digits under 60.
        if i > 0 && (f.len() != 2 || v >= 60) {
            return None;
        }
        secs = secs * 60 + v;
    }
    Some((secs * 1000, rest[end + 1..].trim_start()))
}

/// The last `[m:ss]` marker that starts a paragraph at or before character `at` of `text`.
pub(crate) fn marker_before(text: &str, at: usize) -> Option<String> {
    let mut found = None;
    let mut pos = 0usize;
    for para in text.split("\n\n") {
        if pos > at {
            break;
        }
        let trimmed = para.trim_start();
        if let Some((ms, _)) = parse_marker(trimmed) {
            found = Some(format_time(ms));
        }
        pos += para.chars().count() + 2;
    }
    found
}

/// One timed paragraph of a video's text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimedParagraph {
    pub start_ms: u64,
    pub end_ms: u64,
    /// The paragraph without its time marker.
    pub text: String,
}

/// The timed paragraphs of a video's text (paragraphs without a marker are left out). Each ends
/// where the next begins; the last at `duration_ms`.
pub fn timed_paragraphs(text: &str, duration_ms: u64) -> Vec<TimedParagraph> {
    let mut out: Vec<TimedParagraph> = Vec::new();
    for para in text.split("\n\n") {
        let Some((start_ms, rest)) = parse_marker(para.trim()) else {
            continue;
        };
        if let Some(last) = out.last_mut() {
            last.end_ms = start_ms.max(last.start_ms);
        }
        out.push(TimedParagraph {
            start_ms,
            end_ms: duration_ms.max(start_ms),
            text: rest.trim().to_owned(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_written_and_read_back() {
        assert_eq!(format_time(0), "0:00");
        assert_eq!(format_time(760_400), "12:40");
        assert_eq!(format_time(3_723_000), "1:02:03");
        assert_eq!(parse_marker("[12:40] budget"), Some((760_000, "budget")));
        assert_eq!(parse_marker("[1:02:03] x"), Some((3_723_000, "x")));
        assert_eq!(parse_marker("[12:4] x"), None);
        assert_eq!(parse_marker("[a:40] x"), None);
        assert_eq!(parse_marker("[1:75] x"), None);
        assert_eq!(parse_marker("no marker"), None);
    }

    #[test]
    fn the_marker_before_a_position_is_the_paragraphs_own() {
        let text = "[0:00] hello there\n\n[0:30] the budget was approved\n\n[1:10] bye";
        let at = text.find("budget").unwrap_or(0);
        assert_eq!(marker_before(text, at).as_deref(), Some("0:30"));
        assert_eq!(marker_before(text, 0).as_deref(), Some("0:00"));
        assert_eq!(marker_before("plain text", 3), None);
    }

    #[test]
    fn paragraphs_end_where_the_next_begins() {
        let p = timed_paragraphs("[0:00] a\n\n[0:30] b\n\nuntimed\n\n[1:10] c", 90_000);
        assert_eq!(
            p.iter()
                .map(|p| (p.start_ms, p.end_ms, p.text.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (0, 30_000, "a"),
                (30_000, 70_000, "b"),
                (70_000, 90_000, "c")
            ]
        );
    }

    #[test]
    fn clock_reads_ffmpeg_times() {
        assert_eq!(clock("00:00:05.01"), Some(Duration::from_secs_f64(5.01)));
        assert_eq!(clock("01:02:03.00"), Some(Duration::from_secs(3723)));
        assert_eq!(clock("N/A"), None);
    }
}
