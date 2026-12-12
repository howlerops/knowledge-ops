//! Spec 0214: the server's idle exit waits for a video being read. A video job runs for minutes
//! (ffmpeg, then speech-to-text part by part); stopping the Machine under it would lose the
//! work and leave a job directory behind.
//!
//! The clock is moved by hand and nothing sleeps: the speech-to-text of the job waits on the
//! test, which checks the idle monitor while the job is inside it. Without `ffmpeg` the real job
//! is SKIPPED and only the job counter is checked.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ko_api::{Activity, BackgroundDuty, Clock, Duty, IdleMonitor, IdlePolicy, Verdict};
use ko_files::{Extraction, Files, MediaConfig, Placement, Upload, begin_media_job};
use ko_graph::Graph;
use ko_kernel::{Actor, LabelSet, Person, PersonId, Region, TenantCtx, TenantId};
use ko_models::{ModelError, ProviderInfo, SpeechToText, Transcript, TranscriptSegment};
use ko_policy::{Authorizer, PolicySet};
use ko_store::MemoryStore;
use ko_vault::Vault;
use tokio::sync::Notify;

struct FakeClock(Mutex<DateTime<Utc>>);

impl FakeClock {
    fn advance(&self, secs: i64) {
        *self.0.lock().unwrap() += chrono::Duration::seconds(secs);
    }
}

impl Clock for FakeClock {
    fn now(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap()
    }
}

const IDLE_AFTER: i64 = 60;

fn monitor() -> (Arc<FakeClock>, IdleMonitor) {
    let clock = Arc::new(FakeClock(Mutex::new(
        DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
    )));
    let activity = Activity::new(clock.clone());
    let duties: Vec<Arc<dyn Duty>> = vec![Arc::new(BackgroundDuty)];
    let monitor = IdleMonitor::new(
        IdlePolicy {
            exit_after: Some(Duration::from_secs(IDLE_AFTER as u64)),
            wake_interval: None,
        },
        clock.clone(),
        activity,
        duties,
    );
    (clock, monitor)
}

fn waits_for_video(v: &Verdict) -> bool {
    matches!(v, Verdict::Stay(reasons) if reasons.contains(&"video_job_running"))
}

/// Speech-to-text that says when the job has reached it and answers only when the test lets it.
struct GatedStt {
    entered: Notify,
    release: Notify,
}

#[async_trait]
impl SpeechToText for GatedStt {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "gated".into(),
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
        self.entered.notify_one();
        self.release.notified().await;
        Ok(Transcript {
            text: "We ship on Friday.".into(),
            language: "en".into(),
            segments: vec![TranscriptSegment {
                start_ms: 0,
                end_ms: 2_000,
                text: "We ship on Friday.".into(),
            }],
        })
    }
}

fn have_ffmpeg() -> bool {
    Command::new("ffmpeg")
        .arg("-version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[tokio::test]
async fn idle_exit_waits_for_a_video_job() {
    let (clock, monitor) = monitor();
    clock.advance(IDLE_AFTER + 1);
    assert_eq!(monitor.check().await, Verdict::Exit, "nothing to wait for");

    // The counter the files engine keeps while a video is read.
    let job = begin_media_job();
    assert!(waits_for_video(&monitor.check().await));
    drop(job);
    // The quiet period is counted from the last look the job kept the process up.
    assert_eq!(
        monitor.check().await,
        Verdict::Stay(vec!["quiet_period_not_over"])
    );
    clock.advance(IDLE_AFTER + 1);
    assert_eq!(monitor.check().await, Verdict::Exit);

    if !have_ffmpeg() {
        println!("SKIPPED: the real video job (ffmpeg is not installed)");
        return;
    }

    // A real job: the monitor checked while the job is in speech-to-text.
    let scratch = std::env::temp_dir().join(format!("ko-video-idle-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&scratch).unwrap();
    let video = scratch.join("clip.mp4");
    let status = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y"])
        .args([
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=160x120:rate=10:duration=4",
        ])
        .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=4"])
        .args(["-c:v", "mpeg4", "-c:a", "aac", "-shortest"])
        .arg(&video)
        .status()
        .unwrap();
    assert!(status.success());
    let bytes = std::fs::read(&video).unwrap();

    let store = Arc::new(MemoryStore::new());
    let vault = Arc::new(Vault::in_memory());
    let graph = Graph::new(
        store,
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    )
    .with_vault((*vault).clone());
    let tenant = TenantId::new();
    let admin = Person {
        id: PersonId::new(),
        display_name: "Ada".into(),
        email: None,
        manager: None,
        locale: None,
    };
    let me = TenantCtx::new(tenant, Region::new("us-east"), Actor::Person(admin.id));
    graph.bootstrap(&me, admin).await.unwrap();
    let stt = Arc::new(GatedStt {
        entered: Notify::new(),
        release: Notify::new(),
    });
    let files = Files::new(graph, vault)
        .with_stt(stt.clone(), false)
        .with_media(MediaConfig::in_dir(scratch.join("media")));
    let item = files
        .upload(
            &me,
            Upload {
                name: "clip.mp4".into(),
                declared_mime: None,
                bytes,
                placement: Placement::Company,
                labels: LabelSet::empty(),
                now: DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
            },
        )
        .await
        .unwrap()
        .item;

    let worker = files.clone();
    let sys = TenantCtx::new(tenant, Region::new("us-east"), Actor::System);
    let running = tokio::spawn(async move { worker.extract(&sys, item.id).await });
    stt.entered.notified().await;
    // Quiet for far longer than the idle period, and still the process stays up.
    clock.advance(10 * IDLE_AFTER);
    assert!(waits_for_video(&monitor.check().await));

    stt.release.notify_one();
    let done = running.await.unwrap().unwrap().item;
    assert!(
        matches!(done.extraction, Extraction::Done { .. }),
        "{:?}",
        done.extraction
    );
    assert!(!waits_for_video(&monitor.check().await));
    clock.advance(IDLE_AFTER + 1);
    assert_eq!(monitor.check().await, Verdict::Exit);
    let _ = std::fs::remove_dir_all(&scratch);
}
