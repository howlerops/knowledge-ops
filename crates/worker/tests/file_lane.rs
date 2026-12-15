//! Reading a file beside the lane (spec 0216): the read holds no lane, only its quick record does;
//! an erasure during the read wins; a file's sources are ingested a few at a time; a read that
//! fails for good, or a file whose read was lost, does not stay "Reading…" for ever.

#![allow(clippy::unwrap_used)]
mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use common::{Env, Setup, T, acme_claim, env_with, extraction, ts};
use ko_files::{Extraction, MediaConfig, Placement, Upload};
use ko_kernel::LabelSet;
use ko_models::{ModelError, ProviderInfo, SpeechToText, Transcript};
use ko_worker::{
    FILE_INGEST_BATCH, Job, JobQueue, JobRetry, STUCK_FILE_AFTER, STUCK_FILE_REASON, Worker,
};
use tokio::sync::{Notify, Semaphore};

/// Speech-to-text that says when it was called and answers only once let go.
struct HeldStt {
    started: Notify,
    release: Semaphore,
    words: &'static str,
}

impl HeldStt {
    fn new(words: &'static str) -> Arc<Self> {
        Arc::new(Self {
            started: Notify::new(),
            release: Semaphore::new(0),
            words,
        })
    }
}

#[async_trait]
impl SpeechToText for HeldStt {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "held".into(),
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
        self.started.notify_one();
        let _go = self.release.acquire().await;
        Ok(Transcript {
            text: self.words.to_owned(),
            language: "en".into(),
            segments: Vec::new(),
        })
    }
}

/// A directory of its own, removed when dropped.
struct Scratch(tempfile::TempDir);

impl Scratch {
    fn new(name: &str) -> Self {
        Self(tempfile::Builder::new().prefix(name).tempdir().unwrap())
    }

    fn path(&self) -> PathBuf {
        self.0.path().to_path_buf()
    }

    fn media(&self) -> MediaConfig {
        MediaConfig::in_dir(self.path().join("media"))
    }
}

/// One second of 16 kHz mono 16-bit silence as a WAV file.
fn wav() -> Vec<u8> {
    let data: Vec<u8> = vec![0; 32_000];
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&16_000u32.to_le_bytes());
    b.extend_from_slice(&32_000u32.to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(data.len() as u32).to_le_bytes());
    b.extend_from_slice(&data);
    b
}

fn upload(name: &str, bytes: Vec<u8>, placement: Placement) -> Upload {
    Upload {
        name: name.to_owned(),
        declared_mime: None,
        bytes,
        placement,
        labels: LabelSet::empty(),
        now: ts(),
    }
}

/// An env whose speech-to-text is `stt` and whose media live in `scratch`.
fn env_on(stt: Arc<dyn SpeechToText>, scratch: &Scratch) -> Env {
    let mut env = env_with(Setup::default());
    env.models.stt = Some(stt);
    env.rt = env.runtime(Setup::default());
    env.rt.set_media_config(scratch.media());
    env
}

async fn claim_texts(t: &T) -> Vec<String> {
    t.claims()
        .await
        .into_iter()
        .map(|c| c.value.statement)
        .collect()
}

async fn kinds(env: &Env) -> Vec<&'static str> {
    env.queue
        .unfinished()
        .await
        .iter()
        .map(|q| q.job.kind())
        .collect()
}

#[tokio::test]
async fn a_save_goes_ahead_while_a_file_is_being_read() {
    let scratch = Scratch::new("save");
    let stt = HeldStt::new("The recording says hello.");
    let env = env_on(stt.clone(), &scratch);
    let t = env.tenant("acme").await;
    let ctx = t.admin_ctx();

    // A recording whose transcription does not end until the test says so ...
    let audio =
        t.rt.upload_file(&ctx, upload("memo.wav", wav(), Placement::Personal))
            .await
            .unwrap();
    let rt = env.rt.clone();
    let drain = tokio::spawn(async move { Worker::new(rt).run_until_idle(ts()).await });
    tokio::time::timeout(Duration::from_secs(20), stt.started.notified())
        .await
        .unwrap();

    // ... and, while it is being read, a company file is saved: its text is read and its claim
    // made on the lane, which the recording does not hold.
    env.script_ok(extraction(vec![acme_claim(
        "payment_terms",
        "net30",
        "Acme pays net 30.",
        1,
    )]));
    t.rt.upload_file(
        &ctx,
        upload(
            "terms.txt",
            b"Acme pays net 30.".to_vec(),
            Placement::Company,
        ),
    )
    .await
    .unwrap();
    let saved = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if claim_texts(&t).await == vec!["Acme pays net 30.".to_owned()] {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(
        saved.is_ok(),
        "the save went ahead while the recording was read"
    );
    let pending =
        t.rt.files()
            .unwrap()
            .get(&ctx, audio.item.id)
            .await
            .unwrap();
    assert_eq!(pending.extraction, Extraction::Pending, "still being read");

    stt.release.add_permits(1);
    tokio::time::timeout(Duration::from_secs(20), drain)
        .await
        .unwrap()
        .unwrap();
    let done =
        t.rt.files()
            .unwrap()
            .get(&ctx, audio.item.id)
            .await
            .unwrap();
    assert!(matches!(done.extraction, Extraction::Done { .. }));
    assert!(env.queue.dead().await.is_empty());
}

#[tokio::test]
async fn an_erasure_during_reading_writes_nothing_back() {
    let scratch = Scratch::new("erase");
    let stt = HeldStt::new("The secret pelican plan.");
    let env = env_on(stt.clone(), &scratch);
    let t = env.tenant("acme").await;
    let ctx = t.admin_ctx();
    let audio =
        t.rt.upload_file(&ctx, upload("plan.wav", wav(), Placement::Company))
            .await
            .unwrap();
    let rt = env.rt.clone();
    let drain = tokio::spawn(async move { Worker::new(rt).run_until_idle(ts()).await });
    tokio::time::timeout(Duration::from_secs(20), stt.started.notified())
        .await
        .unwrap();

    // Erased while its sound is being transcribed.
    t.rt.erase_file(&ctx, audio.item.id, ts()).await.unwrap();
    stt.release.add_permits(1);
    tokio::time::timeout(Duration::from_secs(20), drain)
        .await
        .unwrap()
        .unwrap();

    // The transcript was never written, nothing was queued for ingest, and no job failed.
    assert!(matches!(
        t.rt.files().unwrap().get(&ctx, audio.item.id).await,
        Err(ko_files::FilesError::UnknownItem(_))
    ));
    let sys = t.sys();
    assert!(
        t.rt.files()
            .unwrap()
            .stuck_items(&sys, ts() + chrono::Duration::days(1))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(env.queue.dead().await.is_empty());
    assert!(claim_texts(&t).await.is_empty());
    assert!(
        env.chat
            .requests()
            .iter()
            .all(|r| r.messages.iter().all(|m| !m.content.contains("pelican"))),
        "the transcript never reached claim extraction"
    );
}

#[tokio::test]
async fn a_files_sources_are_ingested_in_batches() {
    let scratch = Scratch::new("batches");
    let env = env_on(HeldStt::new("unused"), &scratch);
    let t = env.tenant("acme").await;
    let ctx = t.admin_ctx();
    let text = (0..3000)
        .map(|i| format!("Paragraph {i} says Acme pays net 30 and ships on Mondays."))
        .collect::<Vec<_>>()
        .join("\n\n");
    let up =
        t.rt.upload_file(
            &ctx,
            upload("long.txt", text.into_bytes(), Placement::Company),
        )
        .await
        .unwrap();
    let worker = Worker::new(env.rt.clone());

    // The read: then one `Ingest` of the first few sources and the rest of the chain behind it.
    assert!(worker.run_once(ts()).await);
    let item = t.rt.files().unwrap().get(&ctx, up.item.id).await.unwrap();
    assert!(
        item.sources.len() > 2 * FILE_INGEST_BATCH,
        "{} sources",
        item.sources.len()
    );
    assert_eq!(kinds(&env).await, vec!["ingest", "ingest_file"]);
    let first = env.queue.next().await.unwrap();
    let Job::Ingest { sources, .. } = &first.job else {
        panic!("{:?}", first.job)
    };
    assert_eq!(sources[..], item.sources[..FILE_INGEST_BATCH]);
    env.queue.done(first.id).await;

    // Work saved meanwhile goes before the file's next batch.
    env.queue
        .enqueue(Job::Reindex { tenant: t.id() })
        .await
        .unwrap();
    assert!(worker.run_once(ts()).await, "the chain's next link");
    assert_eq!(kinds(&env).await, vec!["reindex", "ingest", "ingest_file"]);
    let queued = env.queue.unfinished().await;
    let Job::Ingest { sources, .. } = &queued[1].job else {
        panic!("{:?}", queued[1].job)
    };
    assert_eq!(
        sources[..],
        item.sources[FILE_INGEST_BATCH..2 * FILE_INGEST_BATCH]
    );
    let Job::IngestFile { from, .. } = &queued[2].job else {
        panic!("{:?}", queued[2].job)
    };
    assert_eq!(*from, 2 * FILE_INGEST_BATCH);

    // Once the file is erased, the chain ends without queuing anything more.
    t.rt.erase_file(&ctx, item.id, ts()).await.unwrap();
    let others = env
        .queue
        .take_waiting(t.id(), 100, &|j: &Job| !matches!(j, Job::IngestFile { .. }))
        .await;
    for q in others {
        env.queue.done(q.id).await;
    }
    assert_eq!(kinds(&env).await, vec!["ingest_file"]);
    assert!(worker.run_once(ts()).await);
    assert!(!kinds(&env).await.contains(&"ingest"));
    assert!(!kinds(&env).await.contains(&"ingest_file"));
}

#[tokio::test]
async fn a_dead_lettered_read_marks_the_item_failed() {
    let scratch = Scratch::new("dead");
    let mut env = env_on(HeldStt::new("unused"), &scratch);
    env.rt = env.rt.clone().with_job_retry(JobRetry {
        sleeper: Some(Arc::new(|_| Box::pin(async {}))),
        ..JobRetry::default()
    });
    env.rt.set_media_config(scratch.media());
    let t = env.tenant("acme").await;
    let ctx = t.admin_ctx();
    let audio =
        t.rt.upload_file(&ctx, upload("memo.wav", wav(), Placement::Personal))
            .await
            .unwrap();
    // The media directory can no longer be made (a file stands where its parent should be):
    // every read of the recording fails, and not because of its words.
    let blocker = scratch.path().join("blocked");
    std::fs::write(&blocker, b"not a directory").unwrap();
    env.rt
        .set_media_config(MediaConfig::in_dir(blocker.join("media")));

    Worker::new(env.rt.clone()).run_until_idle(ts()).await;
    let dead = env.queue.dead().await;
    assert_eq!(dead.len(), 1);
    assert_eq!(dead[0].0.job.kind(), "extract_file");
    let item =
        t.rt.files()
            .unwrap()
            .get(&ctx, audio.item.id)
            .await
            .unwrap();
    assert_eq!(
        item.extraction,
        Extraction::Failed {
            why: "reading this file failed; upload it again".to_owned()
        }
    );
}

#[tokio::test]
async fn a_stuck_pending_item_is_requeued_then_failed() {
    let scratch = Scratch::new("stuck");
    let env = env_on(HeldStt::new("unused"), &scratch);
    let t = env.tenant("acme").await;
    let ctx = t.admin_ctx();
    // Stored, but its job was lost (a crash between the upload and its job).
    let item =
        t.rt.files()
            .unwrap()
            .upload(
                &ctx,
                upload("notes.txt", b"Notes.".to_vec(), Placement::Personal),
            )
            .await
            .unwrap()
            .item;
    assert_eq!(item.extraction, Extraction::Pending);
    let later =
        ts() + chrono::Duration::from_std(STUCK_FILE_AFTER).unwrap() + chrono::Duration::seconds(1);

    // Too young to be stuck.
    assert_eq!(t.rt.sweep_stuck_files(ts()).await.unwrap().requeued, 0);
    // Stuck: queued again, once; while that job waits it is not queued twice.
    assert_eq!(t.rt.sweep_stuck_files(later).await.unwrap().requeued, 1);
    assert_eq!(t.rt.sweep_stuck_files(later).await.unwrap().requeued, 0);
    assert_eq!(kinds(&env).await, vec!["extract_file"]);

    // The job is lost again, twice: the second time the item is given up on.
    let lose = || async {
        let q = env.queue.next().await.unwrap();
        env.queue.done(q.id).await;
    };
    lose().await;
    assert_eq!(t.rt.sweep_stuck_files(later).await.unwrap().requeued, 1);
    lose().await;
    let swept = t.rt.sweep_stuck_files(later).await.unwrap();
    assert_eq!((swept.requeued, swept.failed), (0, 1));
    let failed = t.rt.files().unwrap().get(&ctx, item.id).await.unwrap();
    assert_eq!(
        failed.extraction,
        Extraction::Failed {
            why: STUCK_FILE_REASON.to_owned()
        }
    );
    assert!(env.queue.unfinished().await.is_empty());
    // Nothing left to sweep.
    assert_eq!(
        t.rt.sweep_stuck_files(later).await.unwrap(),
        ko_worker::SweptFiles::default()
    );
}
