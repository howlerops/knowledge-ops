# 0214: Video in the Vault: transcript, key frames and playback

- **Wave:** 115
- **Crates:** `ko-files` (detect, extract), `ko-vault` (blob storage behind a trait that exists), `ko-api` (upload size, ranged content), `apps/ui` (player in the Vault sheet)
- **Depends on:** 0051/0052 (upload vault), 0213 (a speech provider set), 0212
- **Plan reference:** `docs/specs/0051-upload-vault.md`, `docs/adr/0021-vault-documents-and-versions.md`
- **Status:** proposed, waiting on Jacob's reading of "video support" and his OK on storage and model costs. Nothing is built.

## Reading of the ask

"Video support" is read as: a person can put a video (a recorded meeting, a demo, a walkthrough)
into the knowledge base, the company brain can answer from what was said and shown in it with
citations to the moment, and the video plays in the Vault. Other readings, and why they rank lower:

- **Recording video in the app** (a video message or a screen recording): useful later, but the
  stored result is the same video item, so this spec is the base for it.
- **Meeting recordings pulled in from Zoom or Google Meet**: the likeliest source of most videos.
  A connector would land the files through the same path; the connector is its own spec.
- **Video calls inside the app**: a different product; out of scope.

## What already exists

- Uploads go through `ko-files`: detect the type, seal the bytes in the vault, extract text in the
  background, index it. Audio files are already transcribed (`files.rs`, `transcribe`), once a
  speech provider is set (spec 0213).
- `video/mp4` and `video/webm` are detected but stored as `Opaque`: kept, no text, not searchable.
- Images can be described by a vision model (`POST /v1/files/{id}/perceptions`).
- Limits: 25 MB a file by default per workspace, 128 MB hard cap on the upload route.
- Bytes are sealed under `KO_VAULT_DIR` on the Fly volume: 3 GB provisioned, about 0.34 GB used
  (read 2026-12-12). `/v1/files/{id}/content` returns the whole file; it has no `Range` support.
- The server image has no `ffmpeg`.

## Decision

1. **Transcript first.** Pull the audio track out with `ffmpeg` (`-vn`, mono 16 kHz opus or mp3,
   so an hour is about 15 to 30 MB), split it into parts under the provider's size cap on
   silence, transcribe each part with the speech provider from 0213, and keep the timestamps. The
   transcript becomes the item's text, with a time on each paragraph, so answers can cite
   "at 12:40" and open the player there.
2. **Key frames second, and off by default.** Take a frame at each scene change (at most one
   every 10 s, at most 60 a video), store them as derived images of the item, and describe them
   only when the workspace turns on "describe what's on screen", because each description is a
   vision-model call. Slides and screen shares are where this pays off.
3. **Playback.** Serve `/v1/files/{id}/content` with `Range` (206 Partial Content) so iPhone
   Safari can play and seek; the Vault sheet shows a native `<video>` element through the page
   host (nsh has no video element), with the transcript beside it; a tap on a time seeks.
4. **Storage.** Videos are large. Two choices for Jacob:
   - **Grow the Fly volume** (simplest; $0.15 per GB a month, provisioned; e.g. 20 GB is $3 a month,
     about 17 GB more than today).
   - **Cloudflare R2 for video bytes** (cheaper at size, free egress: $0.015 per GB a month,
     moving to $0.0185 from 2027, first 10 GB free; needs a new bucket and credentials, which the
     current rules do not cover). The vault's `Blobs` trait already allows a second backend.
   Recommendation: grow the volume to 20 GB now; move to R2 only if videos pass about 50 GB.
5. **Limits.** A per-workspace video cap, default 2 GB a file and 2 hours, uploaded in parts
   (resumable, 16 MB chunks) because a single 128 MB request is the hard cap and phones drop
   long uploads. The Machine never holds a whole video in memory: `ffmpeg` streams from the
   sealed blob through a temporary file under `/data/tmp`, deleted when the job ends.
6. **One Machine that sleeps.** Extraction runs on the background lane as other files do. The
   Machine must not stop mid-job: the idle exit (`KO_EXIT_WHEN_IDLE_SECONDS`) waits while a
   video job runs. An hour of video takes about a minute of `ffmpeg` on 2 shared CPUs for the
   audio track and a few seconds of transcription.
7. **Erasure.** Erasing a video erases its derived audio, frames, descriptions and transcript in
   the same commit, as other files do (0053, 0193).

## Files you own

- `crates/files/src/detect.rs`, `crates/files/src/files.rs`, `crates/files/src/media.rs` (new)
- `crates/api/src/files.rs` (ranged content, chunked upload routes), `crates/api/src/lib.rs`
- `crates/vault/src/blobs.rs` only if R2 is chosen
- `deploy/docker/Dockerfile.server*` (add `ffmpeg`, about 80 MB more image)
- `apps/ui/host.js` (video element), `apps/ui/src/screens/Vault.tsx`, `apps/ui/src/state/vault.ts`
- Tests under `crates/files/tests/`, `crates/api/tests/`, `apps/ui/tests/`

## Acceptance tests

- `video_mp4_gets_a_timed_transcript` and `video_webm_gets_a_timed_transcript` (mock STT, small fixtures).
- `long_audio_is_split_under_the_provider_cap`.
- `content_serves_ranges` (206, `Content-Range`, `Accept-Ranges`).
- `chunked_upload_resumes_after_a_dropped_part`.
- `frames_are_taken_but_not_described_by_default`.
- `erasing_a_video_erases_everything_derived`.
- `idle_exit_waits_for_a_video_job`.
- `ui: Vault sheet plays a video and seeks from the transcript` (Playwright, phone and desktop).

## Cost and what needs Jacob's OK

- Speech: the provider from 0213; at $0.04 an hour of audio, 100 hours of video is $4.
- Storage: a bigger volume (about $3 a month at 20 GB) or an R2 bucket.
- Frame descriptions, only if turned on: one vision call a frame, up to 60 a video.

## Out of scope

- Recording video in the app; meeting-recording connectors; video calls.
- Transcoding for playback (files that Safari cannot play are kept and transcribed, with a
  "download to watch" note).
