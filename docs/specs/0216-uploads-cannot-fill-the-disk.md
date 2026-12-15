# 0216: One big upload can no longer stall or break the app

- **Wave:** 115
- **Crates:** `ko-files` (space checks, open uploads, video and audio reading in parts with progress,
  the stuck-item sweep), `ko-worker` (file reading beside the lane, a file's ingest in batches,
  dead-lettered reads), `ko-stt-local` (time limit, windows, live speech first), `ko-api` (storage
  cap counts open uploads, 507 on a full disk); `deploy/fly/fly.toml` (`[env]` only)
- **Depends on:** 0051/0052 (upload vault), 0213 (local speech-to-text), 0214 (video), 0192 (ADR 0020)
- **Plan reference:** gap audit 2026-12-14, gap 2 (`areas/04-ingest.md` #1-5, `areas/07-ops.md` #6, #8,
  `areas/01-specs-vs-built.md` #2-3), `docs/adr/0020-model-calls-off-the-lane.md`

## Goal

Production is one Fly Machine with 2 GB of memory and a 3 GB volume at `/data` (about 343 MB used).
The disk is not enlarged. Today four or five large videos, or a few abandoned uploads, fill the volume
and then every vault, index and save write fails; a long video or a big file holds its workspace's
lane (every save and erasure waits) for minutes to hours; a cut job starts the whole video again and
an item left Pending shows "Reading…" for ever; whisper has no time limit, decodes a long recording
whole into memory, and the microphone answers 503 while a file is being transcribed. When this is
done a workspace has a storage cap on by default, the server refuses an upload before the disk gets
too full, a video read keeps its progress and makes no lasting plaintext copy, reading a file does not
hold the lane, a file's claims are extracted in small batches, nothing stays Pending for ever, and
live speech goes before file transcription.

## Files you own

- `crates/files/**`, `crates/worker/**`, `crates/stt-local/**`
- `crates/api/src/files.rs`, `crates/api/src/quota.rs`, `crates/api/src/speech.rs`,
  `crates/api/src/download.rs`, new test files under `crates/api/tests/` (`storage_cap.rs`)
- `deploy/fly/fly.toml` (`[env]` only), `docs/DEPLOY-FLY.md` (one new section: "Storage cap and free
  space"), this spec, `work/items/0216.toml`

## Public API (contract)

All additive.

`ko-files`:

```rust
// media.rs
pub struct MediaConfig { /* existing fields */ pub min_free_bytes: u64 }   // KO_MIN_FREE_MB, default 300
pub const DEFAULT_MIN_FREE_BYTES: u64;
pub fn sweep_media_leftovers(config: &MediaConfig) -> usize;               // job dirs of dead processes

// space.rs
pub struct NoSpace { pub needed: u64, pub available: u64, pub floor: u64 }
pub const NO_SPACE_MESSAGE: &str;  // "There isn't enough space for this file. Delete some files or ask an admin for more space."
impl Files {
    pub fn with_free_space_probe(self, probe: FreeSpaceProbe) -> Self;
    pub fn free_space(&self) -> Option<u64>;
    pub async fn check_space(&self, ctx: &TenantCtx, incoming: u64) -> Result<(), NoSpace>;
    pub async fn open_upload_bytes(&self, ctx: &TenantCtx, now: DateTime<Utc>) -> Result<OpenUploads, FilesError>;
    pub async fn sweep_expired_uploads(&self, ctx: &TenantCtx, now: DateTime<Utc>) -> usize;
}
pub type FreeSpaceProbe = Arc<dyn Fn(&Path) -> Option<u64> + Send + Sync>;
pub struct OpenUploads { pub count: usize, pub declared: u64, pub remaining: u64 }

// uploads.rs
pub enum UploadError { /* existing */ NoSpace(NoSpace) }

// files.rs: reading split in two so the caller can hold the lane only for the commit
pub struct Prepared { /* opaque */ }
impl Prepared { pub fn item(&self) -> ItemId; pub fn needs_record(&self) -> bool; }
impl Files {
    pub async fn prepare_extract(&self, ctx: &TenantCtx, item: ItemId) -> Result<Prepared, FilesError>;
    pub async fn record_extract(&self, ctx: &TenantCtx, prepared: &Prepared) -> Result<Extracted, FilesError>;
    pub async fn stuck_items(&self, ctx: &TenantCtx, older_than: DateTime<Utc>) -> Result<Vec<Stuck>, FilesError>;
    pub async fn give_up(&self, ctx: &TenantCtx, item: ItemId, why: &str) -> Result<bool, FilesError>;
    pub async fn note_requeued(&self, ctx: &TenantCtx, item: ItemId) -> Result<u32, FilesError>;
}
pub struct Stuck { pub item: ItemId, pub requeued: u32 }
pub const MAX_REQUEUES: u32;
```

`Files::extract` keeps its signature and meaning (prepare then record).

`ko-worker`:

```rust
pub enum Job { /* existing */ IngestFile { tenant: TenantId, item: ItemId, from: usize } }
pub const FILE_INGEST_BATCH: usize;            // sources per Ingest job of one file (4)
pub const MAX_EXTRACT_READS: usize;            // file reads beside the lanes per process (2)
impl Runtime {
    pub fn set_media_config(&self, config: MediaConfig);        // shared by clones
    pub fn set_free_space_probe(&self, probe: FreeSpaceProbe);  // shared by clones
}
impl TenantRuntime { pub async fn sweep_stuck_files(&self, now: DateTime<Utc>) -> Result<SweptFiles, RuntimeError>; }
pub struct SweptFiles { pub requeued: usize, pub failed: usize }
pub const STUCK_FILE_AFTER: Duration;          // 10 minutes
pub const STUCK_FILE_REASON: &str;
```

`ko-stt-local`:

```rust
pub mod gate;   // SpeechGate, Priority, GatePass: one transcription at a time, live speech first
pub mod limits; // TimeLimit { base, per_audio_second: f64, ceiling }, for_audio, for_samples,
                // windows(samples: usize, window: Duration) -> Vec<Range<usize>>, duration_of
impl LocalStt { pub fn with_time_limit(self, l: TimeLimit) -> Self; pub fn with_window(self, d: Duration) -> Self;
                pub fn with_max_audio(self, d: Duration) -> Self; pub fn gate(&self) -> &SpeechGate; }
// audio.rs
pub enum AudioError { /* existing */ TooLong(Duration) }   // Status 413
pub fn samples_in(d: Duration) -> usize;
pub async fn ffmpeg_decode_capped(ffmpeg, audio, timeout, max: Option<Duration>) -> Result<Vec<f32>, AudioError>;
pub async fn to_pcm16k_capped(audio, mime, ffmpeg, timeout, max: Duration) -> Result<Vec<f32>, AudioError>;
```

## Behaviour

1. **Storage cap on by default.** `deploy/fly/fly.toml` `[env]` sets `KO_QUOTA_STORAGE_BYTES` to 2 GiB
   (2147483648): room on the 3 GB volume for Postgres temp files, the text index, job directories and
   the floor. The quota counts the items kept now **plus every unfinished upload in parts** at its
   declared size (a reservation made at `begin_upload`), expired ones swept first. Finishing an upload
   does not count its own reservation twice.
2. **Free-space floor.** Before an upload (one request: before the body is read, from the declared
   length, and again after), before an upload in parts begins (its whole size), before each part, and
   before a video or long audio is copied for reading, the server checks the free space of the data
   directory (the media directory's volume, `statvfs`). If what would be left is under the floor
   (`KO_MIN_FREE_MB`, default 300 MB; the bytes still owed by other open uploads count as used), the
   request is refused with **507** `insufficient_storage` and the message "There isn't enough space for
   this file. Delete some files or ask an admin for more space." Nothing is written. A probe that
   cannot read the free space lets the request through (logged). The storage quota keeps its 429
   `quota_exceeded`, with a plain message.
3. **No lasting plaintext copy.** A video (or long audio) is read from a temporary copy in a job
   directory that is removed on every path (success, failure, error, abandoned future), counted against
   the free-space check (the copy, one sound part and the frames). At the first media job of a process,
   job directories of processes that are not alive any more are removed whatever their age
   (`sweep_media_leftovers`), and the server's tick does the same.
4. **Reading a file is off the lane.** `Job::ExtractFile` is leased like any lane job but runs beside
   the lane (`Lane::Detached`): parsing, transcription and frame work hold no lane. The lane is taken
   only for the commit of the result (`Files::record_extract`), which reads the item again at the head
   it commits on: an item erased meanwhile is not written (the commit is pinned; an erasure that lands
   first makes it a head race, the retry finds the tombstone and writes nothing). Progress kept for a
   video is sealed under the item's own key, so after an erasure nothing can be written or read with it.
   At most two file reads of this process run at a time (video and long audio: one, as before). A
   drain with nothing for the lane looks at the queue again every 250 ms while a read runs beside it,
   so jobs queued after a long read do not wait for it.
5. **A file's claims in small batches.** After a file's text is recorded the worker queues one
   `Ingest` of at most `FILE_INGEST_BATCH` (4) of the item's sources and, when more remain,
   `Job::IngestFile { from: 4 }`, which does the same for the next batch, each time behind everything
   waiting (a file of up to four sources gets one `Ingest`, as before). A save or an
   erasure queued meanwhile runs after at most one batch. An erased item or one no longer ingested
   queues nothing. Crash repair does not queue the sources of an item that has an unfinished
   `IngestFile`.
6. **Progress per part.** A video, and an audio file longer than one part, is read in parts of
   `MediaConfig::part` (10 minutes). After each part the segments so far, the next part and the frames
   are kept (sealed, `Part::Progress` beside the chunks). A job that is cut (restart, deploy) or whose
   part fails resumes at the first part not done. A failed part counts against the item's attempts
   only while no part after it has been done: three failures of the same part without progress fail the
   item. The progress record is removed when the result is recorded and on erasure.
7. **No Pending for ever.** A dead-lettered `ExtractFile` marks its item Failed with a plain reason. The
   tick (`KO_TICK_SECS`, every 15 minutes) sweeps items that are Pending, uploaded more than 10 minutes
   ago and have no unfinished `ExtractFile` and no read running in this process: such an item is queued again (at most `MAX_REQUEUES`, 2, times, counted on the item),
   then marked Failed ("reading this file stopped too often; upload it again"). Expired uploads in
   parts are swept by the tick as well.
8. **Whisper has a time limit.** A transcription may run `base + per_audio_second x length`, at most
   `ceiling` (defaults 30 s + 1.5 x length, at most 30 minutes); past it the call ends with 504 "took too
   long". Audio is run in windows (2 minutes); the limit is checked between windows and as a timeout on
   each, so no run is unbounded.
9. **Long audio is never decoded whole.** An audio file longer than one part goes through the video
   path (probe, WAV parts from the temporary copy, timed paragraphs). `LocalStt` refuses to decode more
   than `max_audio` (default 30 minutes) at once (413-style `Status { 413 }`).
10. **Live speech first.** One transcription runs at a time (`SpeechGate`). A call made in the
    background lane (`ko_models::background`, every job) gives the gate up between windows and takes it
    only when no live call waits; a live call (the microphone, interview voice) waits at most one
    window. A background call waits for the gate without the 120 s limit (it is a job); only a live call
    waiting behind another live call past the queue wait gets 503.

## Acceptance tests

Changed: `ko-files` `tests/video.rs` `long_audio_is_split_into_parts` expected the retry after a failed
part to start from the first part (5 calls); with rule 6 it starts at the failed part (4 calls), and
the test now says so.

- `ko-files` `tests/space.rs`: `an_upload_is_refused_when_the_disk_is_nearly_full` (2),
  `parts_and_beginnings_are_refused_below_the_floor` (2), `open_uploads_are_counted_and_swept` (1, 7),
  `an_unreadable_probe_lets_the_upload_through` (2).
- `ko-files` `tests/video.rs`: `a_video_read_leaves_no_plaintext_copy` (3),
  `a_video_is_refused_reading_when_the_copy_would_not_fit` (3),
  `leftover_job_dirs_of_dead_processes_are_swept_at_start` (3),
  `a_failed_part_resumes_where_it_stopped` (6), `three_failures_of_one_part_fail_the_video` (6),
  `long_audio_is_read_in_parts` (9), `an_erased_video_keeps_no_progress` (4, 6).
- `ko-files` `tests/extract.rs`: `prepare_then_record_writes_nothing_for_an_erased_item` (4),
  `stuck_items_are_requeued_then_given_up` (7).
- `ko-worker` `tests/file_lane.rs`: `a_save_goes_ahead_while_a_file_is_being_read` (4),
  `an_erasure_during_reading_writes_nothing_back` (4), `a_files_sources_are_ingested_in_batches` (5),
  `a_dead_lettered_read_marks_the_item_failed` (7), `a_stuck_pending_item_is_requeued_then_failed` (7).
- `ko-stt-local`: `gate::tests::live_speech_goes_before_waiting_background_work` (10),
  `gate::tests::a_dropped_live_waiter_does_not_block_background_work` (10),
  `limits::tests::time_limit_is_proportional_with_a_ceiling` (8), `limits::tests::windows_cover_the_audio` (8),
  `audio::tests::decoding_stops_at_the_cap` (9).
- `ko-api` `tests/storage_cap.rs`: `a_full_disk_is_a_507_with_a_plain_message` (2),
  `open_uploads_count_against_the_storage_cap` (1), `finishing_an_upload_does_not_count_it_twice` (1).

## Out of scope

- A bigger volume or `auto_extend_size_threshold` (costs money; the owner decides).
- Splitting `ko_interview::Extractor` into plan and write (ADR 0020's deferred step, `crates/interview`):
  done by spec 0225 (`docs/specs/0225-extraction-off-the-lane.md`): extraction's model calls are made beside the lane.
- Releasing a Postgres lease on SIGTERM without counting an attempt (`crates/control-pg`).
- A re-read route, upload progress and errors in the UI, per-item ingest state (gap 10, audit 04 #4, #6).
