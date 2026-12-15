//! Video in the vault (spec 0214): a video gets a timed transcript, read in parts; key frames are
//! taken but described only when the workspace asks; erasing a video erases what came from it.
//!
//! The fixtures are made with `ffmpeg` at test time (a test card and a tone); without `ffmpeg`
//! on `PATH` these tests print SKIPPED and pass.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use common::*;
use ko_files::{
    FileQuery, FilesError, FrameDescriber, Match, MediaConfig, MediaSettings, Placement, SearchIn,
};
use ko_kernel::SourceContent;
use ko_models::{ModelError, ProviderInfo, SpeechToText, Transcript, TranscriptSegment};
use ko_store::{MemoryStore, Ref};
use ko_vault::Vault;

// ------------------------------------------------------------------------------- fixtures

fn have_ffmpeg() -> bool {
    let ok = Command::new("ffmpeg")
        .arg("-version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !ok {
        println!("SKIPPED: ffmpeg is not installed");
    }
    ok
}

/// A directory of its own for one test, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ko-video-{name}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn media(&self) -> MediaConfig {
        let mut c = MediaConfig::in_dir(self.0.join("media"));
        // Short parts so a short fixture is read in several.
        c.part = Duration::from_secs(10);
        c
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn ffmpeg(args: &[&str], out: &Path) -> Vec<u8> {
    let status = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y"])
        .args(args)
        .arg(out)
        .status()
        .unwrap();
    assert!(status.success(), "ffmpeg made {}", out.display());
    std::fs::read(out).unwrap()
}

/// A test card with a tone, `secs` long.
fn mp4(dir: &Path, secs: u32, hz: u32) -> Vec<u8> {
    let v = format!("testsrc=size=160x120:rate=10:duration={secs}");
    let a = format!("sine=frequency={hz}:duration={secs}");
    let out = dir.join(format!("card-{secs}-{hz}.mp4"));
    ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            &v,
            "-f",
            "lavfi",
            "-i",
            &a,
            "-c:v",
            "mpeg4",
            "-c:a",
            "aac",
            "-shortest",
        ],
        &out,
    )
}

fn webm(dir: &Path, secs: u32) -> Vec<u8> {
    let v = format!("testsrc=size=160x120:rate=10:duration={secs}");
    let a = format!("sine=frequency=330:duration={secs}");
    let out = dir.join(format!("card-{secs}.webm"));
    ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            &v,
            "-f",
            "lavfi",
            "-i",
            &a,
            "-c:v",
            "libvpx",
            "-c:a",
            "libopus",
            "-shortest",
        ],
        &out,
    )
}

/// Black and white, swapping every 3 seconds: a scene change every 3 s.
fn flashes(dir: &Path, secs: u32, hz: u32) -> Vec<u8> {
    let v = format!(
        "color=c=black:s=160x120:r=10:d={secs},geq=lum='if(mod(floor(T/3)\\,2)\\,235\\,16)':cb=128:cr=128"
    );
    let a = format!("sine=frequency={hz}:duration={secs}");
    let out = dir.join(format!("flash-{secs}-{hz}.mp4"));
    ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            &v,
            "-f",
            "lavfi",
            "-i",
            &a,
            "-c:v",
            "mpeg4",
            "-c:a",
            "aac",
            "-shortest",
        ],
        &out,
    )
}

fn files_under(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| {
            if e.path().is_dir() {
                files_under(&e.path())
            } else {
                1
            }
        })
        .sum()
}

fn job_dirs(media: &Path) -> usize {
    std::fs::read_dir(media.join("tmp"))
        .map(|d| d.flatten().count())
        .unwrap_or(0)
}

// ------------------------------------------------------------------------------- doubles

/// Speech-to-text that says, for part `n`, the scripted words `n` at 1 s into the part (whisper
/// gives segments like these).
struct TimedStt {
    script: Vec<Vec<(u64, u64, &'static str)>>,
    calls: Mutex<Vec<(usize, String)>>,
}

impl TimedStt {
    fn new(script: Vec<Vec<(u64, u64, &'static str)>>) -> Arc<Self> {
        Arc::new(Self {
            script,
            calls: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<(usize, String)> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl SpeechToText for TimedStt {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "timed".into(),
            model: "test".into(),
            self_hosted: true,
            covered_by_agreement: false,
        }
    }

    async fn transcribe(
        &self,
        audio: &[u8],
        mime: &str,
        _hint: Option<&str>,
    ) -> Result<Transcript, ModelError> {
        let n = {
            let mut calls = self.calls.lock().unwrap();
            calls.push((audio.len(), mime.to_owned()));
            calls.len() - 1
        };
        let segs = self.script.get(n).cloned().unwrap_or_default();
        Ok(Transcript {
            text: segs.iter().map(|s| s.2).collect::<Vec<_>>().join(" "),
            language: "en".into(),
            segments: segs
                .iter()
                .map(|(s, e, t)| TranscriptSegment {
                    start_ms: *s,
                    end_ms: *e,
                    text: (*t).to_owned(),
                })
                .collect(),
        })
    }
}

#[derive(Default)]
struct CountingDescriber {
    calls: Mutex<usize>,
}

#[async_trait]
impl FrameDescriber for CountingDescriber {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "vision".into(),
            model: "test".into(),
            self_hosted: true,
            covered_by_agreement: false,
        }
    }

    async fn describe(&self, jpeg: &[u8]) -> Result<String, ModelError> {
        assert!(jpeg.starts_with(&[0xFF, 0xD8]), "a JPEG");
        *self.calls.lock().unwrap() += 1;
        Ok("a black or white test screen".into())
    }
}

async fn env_with(stt: Arc<dyn SpeechToText>) -> Env {
    Env::on(
        Arc::new(MemoryStore::new()),
        Arc::new(Vault::in_memory()),
        Some((stt, false)),
    )
    .await
}

// ------------------------------------------------------------------------------- tests

#[tokio::test]
async fn video_mp4_gets_a_timed_transcript() {
    if !have_ffmpeg() {
        return;
    }
    let s = Scratch::new("mp4");
    let bytes = mp4(s.path(), 25, 440);
    let stt = TimedStt::new(vec![
        vec![
            (1_000, 3_000, "We start with the"),
            (3_000, 5_000, "quarterly plan."),
        ],
        vec![(2_000, 6_000, "The zebrafish budget is agreed.")],
        vec![(500, 4_000, "Thanks, everyone.")],
    ]);
    let mut e = env_with(stt.clone()).await;
    e.files = e.files.clone().with_media(s.media());

    let item = e
        .put_extracted(e.admin, "standup.mp4", bytes.clone(), Placement::Company)
        .await;
    assert_eq!(item.mime, "video/mp4");
    assert!(
        matches!(item.extraction, ko_files::Extraction::Done { .. }),
        "{:?}",
        item.extraction
    );

    // Three parts of ten seconds or less, each sent as 16 kHz mono WAV.
    let calls = stt.calls();
    assert_eq!(calls.len(), 3, "{calls:?}");
    assert!(calls.iter().all(|(_, mime)| mime == "audio/wav"));

    // The text is the transcript, a time on each paragraph, on the video's clock.
    let ctx = e.admin_ctx();
    let text = e.files.text(&ctx, item.id).await.unwrap().unwrap();
    assert_eq!(
        text,
        "[0:01] We start with the quarterly plan.\n\n\
         [0:12] The zebrafish budget is agreed.\n\n\
         [0:20] Thanks, everyone."
    );
    let media = e.files.media(&ctx, item.id).await.unwrap().unwrap();
    assert!(
        (24_000..=26_000).contains(&media.duration_ms),
        "{}",
        media.duration_ms
    );
    assert!(media.has_audio);
    assert!(!media.described);
    let starts: Vec<u64> = media.transcript.iter().map(|p| p.start_ms).collect();
    // Times are kept to the second, as they are written in the text.
    assert_eq!(starts, vec![1_000, 12_000, 20_000]);
    assert_eq!(
        media.transcript[1].end_ms, 20_000,
        "a paragraph runs to the next"
    );
    assert_eq!(media.transcript[1].text, "The zebrafish budget is agreed.");

    // Every source of the text starts with a time, so a quoted source can be cited.
    for id in &item.sources {
        let rec = e
            .graph
            .open_source(&e.sys(), &Ref::main(), *id)
            .await
            .unwrap()
            .unwrap();
        let SourceContent::Inline { text, .. } = &rec.value.content else {
            panic!("a text source: {:?}", rec.value.content);
        };
        assert!(text.starts_with('['), "{text}");
    }

    // A search hit says when it was said.
    let page = e
        .files
        .search(
            &ctx,
            &FileQuery {
                text: Some("zebrafish".into()),
                search_in: SearchIn::Content,
                ..FileQuery::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(page.hits.len(), 1);
    let Some(Match::Content { snippet }) = &page.hits[0].matched else {
        panic!("{:?}", page.hits[0].matched);
    };
    assert!(snippet.starts_with("[0:12] "), "{snippet}");

    // The bytes read back in ranges, and whole.
    let reader = e.files.reader(&ctx, item.id).await.unwrap();
    assert_eq!(reader.len(), bytes.len() as u64);
    assert_eq!(reader.read(100, 200).await.unwrap(), bytes[100..200]);
    let n = bytes.len() as u64;
    assert_eq!(
        reader.read(n - 10, n + 50).await.unwrap(),
        bytes[bytes.len() - 10..]
    );
    assert_eq!(e.files.download(&ctx, item.id).await.unwrap(), bytes);

    // The job left nothing behind.
    assert_eq!(job_dirs(&s.path().join("media")), 0);
}

#[tokio::test]
async fn video_webm_gets_a_timed_transcript() {
    if !have_ffmpeg() {
        return;
    }
    let s = Scratch::new("webm");
    let bytes = webm(s.path(), 8);
    let mut e = Env::new().await;
    e.files = e.files.clone().with_media(s.media());
    // A provider that gives no segments: the part's text gets the part's start time.
    e.stt
        .push_transcript("Hello from the demo recording.", "en");

    let item = e
        .put_extracted(e.admin, "demo.webm", bytes.clone(), Placement::Company)
        .await;
    assert_eq!(item.mime, "video/webm");
    let calls = e.stt.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].mime, "audio/wav");
    // About 8 s of 16-bit 16 kHz mono.
    assert!(
        (250_000..=262_000).contains(&calls[0].audio_len),
        "{}",
        calls[0].audio_len
    );
    let ctx = e.admin_ctx();
    assert_eq!(
        e.files.text(&ctx, item.id).await.unwrap().unwrap(),
        "[0:00] Hello from the demo recording."
    );
    let media = e.files.media(&ctx, item.id).await.unwrap().unwrap();
    assert_eq!(media.transcript.len(), 1);
    assert_eq!(media.transcript[0].start_ms, 0);
    assert_eq!(media.transcript[0].end_ms, media.duration_ms);
    let reader = e.files.reader(&ctx, item.id).await.unwrap();
    assert_eq!(reader.read(0, reader.len()).await.unwrap(), bytes);
}

#[tokio::test]
async fn long_audio_is_split_into_parts() {
    if !have_ffmpeg() {
        return;
    }
    let s = Scratch::new("parts");
    let bytes = mp4(s.path(), 25, 520);
    let mut e = Env::new().await;
    e.files = e.files.clone().with_media(s.media());
    let item = e
        .put(e.admin, "all-hands.mp4", bytes, Placement::Company)
        .await;

    // The second part fails: the job is tried again and nothing is recorded yet. Since spec
    // 0216 the first part is kept (sealed beside the chunks), so the retry starts at the part
    // that failed, not from the start.
    e.stt.push_transcript("one", "en").push_error("busy");
    assert!(matches!(
        e.files.extract(&e.sys(), item.id).await,
        Err(FilesError::Transcription)
    ));
    assert_eq!(
        job_dirs(&s.path().join("media")),
        0,
        "cleaned up on failure"
    );

    e.stt
        .push_transcript("two", "en")
        .push_transcript("three", "en");
    let done = e.files.extract(&e.sys(), item.id).await.unwrap().item;
    assert!(matches!(done.extraction, ko_files::Extraction::Done { .. }));

    // The first attempt's two calls (the second failed), then the second and third parts
    // again: 10 s, 10 s, 10 s and 5 s of 16 kHz mono 16-bit. The first part is not sent twice.
    let lens: Vec<usize> = e.stt.calls().iter().map(|c| c.audio_len).collect();
    assert_eq!(lens.len(), 4, "{lens:?}");
    let near = |got: usize, want: usize| got.abs_diff(want) <= 4_000;
    assert!(
        near(lens[0], 320_078) && near(lens[1], 320_078) && near(lens[2], 320_078),
        "{lens:?}"
    );
    assert!(near(lens[3], 160_078), "{lens:?}");
    // No part is longer than the part length, whatever the video's length.
    assert!(lens.iter().all(|l| *l <= 320_078 + 4_000), "{lens:?}");

    // Each part's text is on the video's clock. With no segments from the provider, a part's
    // text is one stretch of the part; stretches that run on make one paragraph of up to 30 s.
    let media = e
        .files
        .media(&e.admin_ctx(), item.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(media.transcript.len(), 1);
    assert_eq!(media.transcript[0].text, "one two three");
    assert_eq!(job_dirs(&s.path().join("media")), 0);
}

#[tokio::test]
async fn frames_are_taken_but_not_described_by_default() {
    if !have_ffmpeg() {
        return;
    }
    let s = Scratch::new("frames");
    let describer = Arc::new(CountingDescriber::default());
    let mut e = Env::new().await;
    e.files = e
        .files
        .clone()
        .with_media(s.media())
        .with_frame_describer(describer.clone());
    let ctx = e.admin_ctx();
    assert!(!e.files.media_settings(&ctx).await.unwrap().describe_frames);

    e.stt
        .push_transcript("first", "en")
        .push_transcript("second", "en")
        .push_transcript("third", "en")
        .push_transcript("fourth", "en");
    let item = e
        .put_extracted(
            e.admin,
            "flashes.mp4",
            flashes(s.path(), 35, 440),
            Placement::Company,
        )
        .await;
    let media = e.files.media(&ctx, item.id).await.unwrap().unwrap();
    // A scene change every 3 s, but at most one frame every 10 s.
    let at: Vec<u64> = media.frames.iter().map(|f| f.at_ms).collect();
    assert!(at.len() >= 3, "{at:?}");
    assert_eq!(at[0], 0);
    assert!(at.windows(2).all(|w| w[1] >= w[0] + 10_000), "{at:?}");
    assert!(at.len() <= 4, "{at:?}");
    for f in &media.frames {
        let jpeg = e.files.frame(&ctx, item.id, f.index).await.unwrap();
        assert!(jpeg.starts_with(&[0xFF, 0xD8]), "a JPEG");
    }
    assert!(matches!(
        e.files.frame(&ctx, item.id, 99).await,
        Err(FilesError::ContentGone)
    ));
    // ... and no model was asked about them.
    assert_eq!(*describer.calls.lock().unwrap(), 0);
    assert!(!media.described);
    let text = e.files.text(&ctx, item.id).await.unwrap().unwrap();
    assert!(!text.contains("On screen"), "{text}");

    // Only an admin turns descriptions on.
    let bob = e.member("Bob").await;
    let on = MediaSettings {
        describe_frames: true,
        max_video_bytes: None,
    };
    assert!(matches!(
        e.files.set_media_settings(&e.ctx(bob), on.clone()).await,
        Err(FilesError::NotUploader)
    ));
    e.files.set_media_settings(&ctx, on).await.unwrap();

    // Turned on, with at most two frames a video: each frame is described once, and the
    // description joins the text at the frame's time.
    let mut config = s.media();
    config.max_frames = 2;
    e.files = e.files.clone().with_media(config);
    e.stt
        .push_transcript("a", "en")
        .push_transcript("b", "en")
        .push_transcript("c", "en")
        .push_transcript("d", "en");
    let other = e
        .put_extracted(
            e.admin,
            "more.mp4",
            flashes(s.path(), 34, 660),
            Placement::Company,
        )
        .await;
    let media = e.files.media(&ctx, other.id).await.unwrap().unwrap();
    assert_eq!(media.frames.len(), 2);
    assert!(media.described);
    assert_eq!(*describer.calls.lock().unwrap(), 2);
    let text = e.files.text(&ctx, other.id).await.unwrap().unwrap();
    assert!(
        text.contains("[0:00] On screen: a black or white test screen"),
        "{text}"
    );
}

#[tokio::test]
async fn erasing_a_video_erases_everything_derived() {
    if !have_ffmpeg() {
        return;
    }
    let s = Scratch::new("erase");
    let mut e = Env::new().await;
    e.files = e.files.clone().with_media(s.media());
    e.stt
        .push_transcript("The secret pelican launch.", "en")
        .push_transcript("More about pelicans.", "en")
        .push_transcript("Done.", "en");
    let item = e
        .put_extracted(
            e.admin,
            "launch.mp4",
            flashes(s.path(), 25, 440),
            Placement::Company,
        )
        .await;
    let ctx = e.admin_ctx();
    let media = e.files.media(&ctx, item.id).await.unwrap().unwrap();
    assert!(!media.frames.is_empty());
    let blobs = s.path().join("media").join("blobs");
    assert!(files_under(&blobs) >= 2, "the video and its frames");
    assert!(e.history_text().await.contains("launch.mp4"));

    e.files.erase(&ctx, item.id, ts(60)).await.unwrap();

    // The chunks and the key frames are gone from the disk ...
    assert_eq!(files_under(&blobs), 0);
    // ... the item, its bytes, frames and transcript are unknown ...
    assert!(matches!(
        e.files.download(&ctx, item.id).await,
        Err(FilesError::UnknownItem(_))
    ));
    assert!(e.files.reader(&ctx, item.id).await.is_err());
    assert!(e.files.media(&ctx, item.id).await.is_err());
    assert!(e.files.frame(&ctx, item.id, 0).await.is_err());
    // ... and the text is shredded in every commit's reach.
    for id in &item.sources {
        let rec = e
            .graph
            .open_source(&e.sys(), &Ref::main(), *id)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(rec.value.content, SourceContent::Shredded { .. }));
    }
    let history = e.history_text().await;
    assert!(!history.contains("pelican"), "no plaintext");
    assert_eq!(job_dirs(&s.path().join("media")), 0);
}

// ------------------------------------------------------------------- spec 0216: disk and parts

/// A tone, `secs` long, as a WAV file.
fn wav_tone(dir: &Path, secs: u32) -> Vec<u8> {
    let a = format!("sine=frequency=440:duration={secs}");
    let out = dir.join(format!("tone-{secs}.wav"));
    ffmpeg(&["-f", "lavfi", "-i", &a], &out)
}

/// Every file under `dir` that holds `needle` (a plaintext copy would).
fn files_holding(dir: &Path, needle: &[u8]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(files_holding(&p, needle));
        } else if let Ok(bytes) = std::fs::read(&p)
            && bytes.windows(needle.len()).any(|w| w == needle)
        {
            out.push(p);
        }
    }
    out
}

/// Speech-to-text that notes how many job directories exist while it is called.
struct PeekStt {
    media: PathBuf,
    seen: Mutex<Vec<usize>>,
}

#[async_trait]
impl SpeechToText for PeekStt {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "peek".into(),
            model: "test".into(),
            self_hosted: true,
            covered_by_agreement: false,
        }
    }

    async fn transcribe(
        &self,
        _audio: &[u8],
        _mime: &str,
        _hint: Option<&str>,
    ) -> Result<Transcript, ModelError> {
        self.seen.lock().unwrap().push(job_dirs(&self.media));
        Ok(Transcript {
            text: "words".into(),
            language: "en".into(),
            segments: Vec::new(),
        })
    }
}

#[tokio::test]
async fn a_video_read_leaves_no_plaintext_copy() {
    if !have_ffmpeg() {
        return;
    }
    let s = Scratch::new("plain");
    let peek = Arc::new(PeekStt {
        media: s.path().join("media"),
        seen: Mutex::new(Vec::new()),
    });
    let mut e = env_with(peek.clone()).await;
    e.files = e.files.clone().with_media(s.media());
    let bytes = mp4(s.path(), 25, 520);
    let item = e
        .put(e.admin, "plain.mp4", bytes.clone(), Placement::Company)
        .await;
    let done = e.files.extract(&e.sys(), item.id).await.unwrap().item;
    assert!(matches!(done.extraction, ko_files::Extraction::Done { .. }));

    // While a part was transcribed, the plaintext copy lived in one job directory ...
    assert_eq!(*peek.seen.lock().unwrap(), vec![1, 1, 1]);
    // ... which is gone now, and nothing under the media directory holds the video's bytes.
    let media = s.path().join("media");
    assert_eq!(job_dirs(&media), 0);
    let needle = &bytes[bytes.len() / 2..bytes.len() / 2 + 256];
    assert!(files_holding(&media, needle).is_empty());
}

#[tokio::test]
async fn a_video_is_refused_reading_when_the_copy_would_not_fit() {
    if !have_ffmpeg() {
        return;
    }
    let s = Scratch::new("full");
    let mut e = Env::new().await;
    let mut media = s.media();
    media.min_free_bytes = 300 * 1024 * 1024;
    e.files = e.files.clone().with_media(media);
    let item = e
        .put(
            e.admin,
            "big.mp4",
            mp4(s.path(), 25, 520),
            Placement::Company,
        )
        .await;
    // The disk says 350 MB are free: the copy and its working room would go under the floor.
    e.files = e
        .files
        .clone()
        .with_free_space_probe(Arc::new(|_| Some(350 * 1024 * 1024)));
    let done = e.files.extract(&e.sys(), item.id).await.unwrap().item;
    let ko_files::Extraction::Failed { why } = &done.extraction else {
        panic!("{:?}", done.extraction)
    };
    assert!(why.contains("not enough free space"), "{why}");
    assert!(!why.contains('-'), "plain words: {why}");
    // Nothing was copied, and speech-to-text was never asked.
    assert_eq!(job_dirs(&s.path().join("media")), 0);
    assert!(e.stt.calls().is_empty());
}

#[tokio::test]
async fn leftover_job_dirs_of_dead_processes_are_swept_at_start() {
    let s = Scratch::new("leftover");
    let media = s.media();
    let tmp = s.path().join("media").join("tmp");
    // A process id that is not running (looked up in /proc where there is one).
    let dead = (1..u32::MAX)
        .map(|i| 4_194_303u32.saturating_sub(i))
        .find(|pid| !Path::new(&format!("/proc/{pid}")).exists())
        .unwrap();
    let own = std::process::id();
    let gone = tmp.join(format!("job-{dead}-abc"));
    let kept = tmp.join(format!("job-{own}-def"));
    let other = tmp.join("not-a-job");
    for d in [&gone, &kept, &other] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(d.join("video"), b"plaintext").unwrap();
    }
    if Path::new("/proc/self").exists() {
        assert_eq!(ko_files::sweep_media_leftovers(&media), 1);
        assert!(!gone.exists(), "a dead process's copy goes");
    }
    assert!(kept.exists(), "this process's own may still be in use");
    assert!(other.exists(), "only job directories are touched");
}

#[tokio::test]
async fn a_failed_part_resumes_where_it_stopped() {
    if !have_ffmpeg() {
        return;
    }
    let s = Scratch::new("resume");
    let mut e = Env::new().await;
    e.files = e.files.clone().with_media(s.media());
    let item = e
        .put(
            e.admin,
            "talk.mp4",
            mp4(s.path(), 25, 520),
            Placement::Company,
        )
        .await;
    e.stt.push_transcript("one", "en").push_error("busy");
    assert!(matches!(
        e.files.extract(&e.sys(), item.id).await,
        Err(FilesError::Transcription)
    ));

    // The process restarts: a new vault over the same graph, keys and media directory.
    let again = ko_files::Files::new(e.graph.clone(), e.vault.clone())
        .with_stt(e.stt.clone(), false)
        .with_media(s.media());
    e.stt
        .push_transcript("two", "en")
        .push_transcript("three", "en");
    let done = again.extract(&e.sys(), item.id).await.unwrap().item;
    assert!(matches!(done.extraction, ko_files::Extraction::Done { .. }));
    // Part one was sent once; part two twice (it failed); part three once.
    assert_eq!(e.stt.calls().len(), 4);
    let media = again.media(&e.admin_ctx(), item.id).await.unwrap().unwrap();
    assert_eq!(media.transcript[0].text, "one two three");
    // Nothing of the progress is left once the text is recorded.
    assert_eq!(job_dirs(&s.path().join("media")), 0);
}

#[tokio::test]
async fn three_failures_of_one_part_fail_the_video() {
    if !have_ffmpeg() {
        return;
    }
    let s = Scratch::new("three");
    let mut e = Env::new().await;
    e.files = e.files.clone().with_media(s.media());
    let item = e
        .put(
            e.admin,
            "talk.mp4",
            mp4(s.path(), 25, 520),
            Placement::Company,
        )
        .await;
    e.stt.push_transcript("one", "en").push_error("busy");
    for _ in 0..2 {
        assert!(matches!(
            e.files.extract(&e.sys(), item.id).await,
            Err(FilesError::Transcription)
        ));
        e.stt.push_error("busy");
    }
    let done = e.files.extract(&e.sys(), item.id).await.unwrap().item;
    let ko_files::Extraction::Failed { why } = &done.extraction else {
        panic!("{:?}", done.extraction)
    };
    assert_eq!(why, "the transcription failed");
    // Part one once, then part two three times.
    assert_eq!(e.stt.calls().len(), 4);
}

#[tokio::test]
async fn long_audio_is_read_in_parts() {
    if !have_ffmpeg() {
        return;
    }
    let s = Scratch::new("audio");
    let mut e = Env::new().await;
    e.files = e.files.clone().with_media(s.media());
    e.stt
        .push_transcript("first", "en")
        .push_transcript("second", "en")
        .push_transcript("third", "en");
    let item = e
        .put(
            e.admin,
            "call.wav",
            wav_tone(s.path(), 25),
            Placement::Company,
        )
        .await;
    let done = e.files.extract(&e.sys(), item.id).await.unwrap().item;
    assert!(matches!(done.extraction, ko_files::Extraction::Done { .. }));
    // Three parts of at most 10 s each, as WAV; never the whole recording at once.
    let calls = e.stt.calls();
    assert_eq!(calls.len(), 3);
    assert!(calls.iter().all(|c| c.mime == "audio/wav"));
    assert!(calls.iter().all(|c| c.audio_len <= 320_078 + 4_000));
    let text = e
        .files
        .text(&e.admin_ctx(), item.id)
        .await
        .unwrap()
        .unwrap();
    assert!(text.contains("first second third"), "{text}");
    // An audio file has no player record of its own.
    assert!(
        e.files
            .media(&e.admin_ctx(), item.id)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(job_dirs(&s.path().join("media")), 0);
}

#[tokio::test]
async fn an_erased_video_keeps_no_progress() {
    if !have_ffmpeg() {
        return;
    }
    let s = Scratch::new("erase-progress");
    let mut e = Env::new().await;
    e.files = e.files.clone().with_media(s.media());
    let item = e
        .put(
            e.admin,
            "talk.mp4",
            mp4(s.path(), 25, 520),
            Placement::Company,
        )
        .await;
    e.stt
        .push_transcript("secret pelican", "en")
        .push_error("busy");
    assert!(matches!(
        e.files.extract(&e.sys(), item.id).await,
        Err(FilesError::Transcription)
    ));
    let blobs = s.path().join("media").join("blobs");
    let with_progress = files_under(&blobs);

    e.files
        .erase(&e.admin_ctx(), item.id, ts(60))
        .await
        .unwrap();
    assert!(with_progress > 0);
    assert_eq!(
        files_under(&blobs),
        0,
        "the chunks and the progress are gone"
    );
    // A read that comes after finds nothing to read and writes nothing.
    assert!(matches!(
        e.files.extract(&e.sys(), item.id).await,
        Err(FilesError::UnknownItem(_))
    ));
    assert_eq!(files_under(&blobs), 0);
    assert!(!e.history_text().await.contains("pelican"));
}
