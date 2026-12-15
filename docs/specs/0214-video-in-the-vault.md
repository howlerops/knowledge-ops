# 0214: Video in the Vault: transcript, key frames and playback

- **Wave:** 115
- **Crates:** `ko-files` (detect, extract, media, chunks, uploads), `ko-api` (ranged content, uploads in parts, idle exit), `apps/ui` (player)
- **Depends on:** 0051/0052 (upload vault), 0213 (a speech provider set), 0212
- **Plan reference:** `docs/specs/0051-upload-vault.md`, `docs/adr/0021-vault-documents-and-versions.md`
- **Status:** built (2026-12-12), except where "Not done yet" says otherwise. Decisions taken by Jacob: speech-to-text is
  open source in the backend (whisper.cpp, `ko-stt-local`, spec 0213), no provider size cap; the disk stays at 3 GB for
  now (a bigger volume needs his OK); storage stays on the vault volume; a per-workspace video cap, 500 MB by default.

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

## Decision (as built)

1. **Transcript first.** `ffmpeg` (a child process, every step under a deadline, `kill_on_drop`) reads the video
   from a plaintext copy in a job directory, probes its length, and pulls out the sound in parts of 10 minutes
   (mono 16 kHz 16-bit WAV, about 19 MB a part), one part at a time, so memory stays bounded whatever the length.
   Each part goes to the workspace's `SpeechToText` (whisper.cpp in production; any provider behind the trait), its
   segments are moved onto the video's clock and grouped into paragraphs (a new one after a 3 s pause, 30 s or 500
   characters). The item's text is the paragraphs, each starting with its time: `[12:40] We agreed the budget...`
   (`[1:02:03]` from an hour on). That text is stored like any file's (sealed `Source`s cut at paragraph breaks), so
   every source starts with a time, the quoted text an answer cites carries the time, and a search snippet starts
   with the time of the paragraph it comes from (`[12:40] ...`; `GET /v1/files` adds `match.at_ms`). Times are kept
   to the second. A provider that gives no segments gives one stretch per part. A part that fails makes the whole
   job retry (as audio does: 3 attempts, then `Failed`). Longer than 4 hours: stored, marked failed.
2. **Key frames, described only when turned on.** One `ffmpeg` pass picks the first frame and then frames at a scene
   change (score above 0.3), at most one every 10 s and at most 60 a video, at most 640 px wide, as JPEGs. They are
   stored sealed beside the video and served by `GET /v1/files/{id}/frames/{n}`. "Describe what's on screen"
   (`describe_frames`, a workspace setting, admins only, off by default) sends each frame to a `FrameDescriber`
   (a vision model; a regulated workspace only to one self-hosted or covered) and adds `[m:ss] On screen: ...` to the
   text. With it off, no model is called for frames.
3. **Playback.** `GET /v1/files/{id}/content` answers one byte range (`Range: bytes=a-b`, `a-`, `-n`) with 206 and
   `Content-Range`, a range past the end with 416 (`Content-Range: bytes */len`), and says `Accept-Ranges: bytes` on
   every answer, for every file. A video is read chunk by chunk as it is sent, never whole. The player
   (`apps/ui/src/ui/VideoPlayer.tsx`) uses nsh's own `<Video>` element (nsh 0.8.0 has one: an HTML `<video>` on the
   web, AVPlayer / MediaPlayer elsewhere), with the transcript under it; a tap on a paragraph seeks there, and the
   paragraph being said is marked. No page-host function was needed.
4. **Storage.** The disk stays at 3 GB. A video's bytes are sealed under the item's own vault key in 4 MiB chunks,
   in files under `<KO_VAULT_DIR>/media/blobs/<tenant>/<item>/` (on the vault's volume), not as vault secrets: no
   base64 or JSON overhead (a secret costs about 1.8 times the file), and a range reads only the chunks it touches.
   Each chunk names its place inside the sealed plaintext, so chunks cannot be swapped. A 500 MB video takes about
   500 MB of disk, plus a plaintext copy in the job directory while it is read (removed when the job ends, also on
   failure; leftovers of a crashed process are swept after 6 hours). So with 3 GB, two or three large videos fill the
   disk; the storage quota (`Quotas::storage_bytes`) and the cap are what stop it.
5. **Limits.** `KO_VIDEO_MAX_MB` (default 500) is the server's cap; a workspace admin may set its own between 1 MB
   and 20 GB (`PUT /v1/files/media-settings {"max_video_mb": n}`, `null` for the default). The one-request upload
   keeps its 25 MB limit; larger files go up in parts: `POST /v1/files/uploads` (name, size, placement, labels:
   checks the place, the right to write, the labels, the cap and the quota), `PUT /v1/files/uploads/{id}/parts/{n}`
   (16 MiB raw parts, any order, again after a dropped request; a part cut off midway stores nothing),
   `GET /v1/files/uploads/{id}` (received and missing parts), `POST .../complete` (the same checks again, then the
   item; 409 `upload_incomplete` lists missing parts; the same bytes already there are a duplicate),
   `DELETE /v1/files/uploads/{id}`. Parts are stored straight as the item's chunks (nothing is copied on
   completion). An upload left for 24 hours is removed by the next one. A file that turns out not to be a video
   must be within the per-file limit and is stored the usual way.
6. **One Machine that sleeps.** Videos are read one at a time per process (a semaphore), on the worker's job like
   any file. The idle exit stays up while a video job runs (`BackgroundDuty` reports `video_job_running` from
   `ko_files::media_jobs_running()`).
7. **Erasure.** Erasing a video shreds its key (every chunk and key frame becomes unreadable at once), removes the
   chunk directory, and erases its transcript sources and any frame descriptions in the same commit as the item,
   as for other files (0053, 0193).
8. **ffmpeg.** `KO_FFMPEG` names the program (default `ffmpeg` on `PATH`). CI installs it; the server images do not
   have it yet (see below).
9. **Play from a cited moment.** Each citation an answer sends a reader carries `quotes` (omitted when empty): for each
   of its sources cut from a file's text that this reader may read, `{ source, file, mime, text }`, the vault item,
   its type and the first 200 characters of the source's text (for a video, `[12:40] ...` first). It is added as the
   answer is sent (`crates/api/src/quotes.rs`: the live `answer` event of `POST /v1/ask` and
   `POST /v1/threads/{id}/ask`, the `turn` event, and every answer of `GET /v1/threads/{id}`), never stored, so each
   reader of a shared thread gets only their own. `Files::quotes` reads each source as the reader and the file with
   the check of `GET /v1/files/{id}`: a source or file they may not read, an erased one, a source not from a file's
   text (a perception about a file, an interview, a connector) gets nothing, and no file id or text leaves. One graph
   view per answer or thread read, at most 32 sources an answer.

## Acceptance tests

- `video_mp4_gets_a_timed_transcript` and `video_webm_gets_a_timed_transcript` (mock STT, small fixtures).
- `long_audio_is_split_into_parts` (parts of bounded length, not a provider cap: whisper.cpp has none).
- `content_serves_ranges` (206, `Content-Range`, `Accept-Ranges`).
- `chunked_upload_resumes_after_a_dropped_part`.
- `frames_are_taken_but_not_described_by_default`.
- `erasing_a_video_erases_everything_derived`.
- `idle_exit_waits_for_a_video_job`.
- `ui: the player seeks from the transcript` (`apps/ui/tests/video.test.mjs`, Playwright, phone and desktop, light
  and dark, against the player's own page until the Vault sheet shows it).
- `a_cited_video_source_says_its_file_type_and_time_to_readers_of_the_file` and
  `quotes_follow_who_may_read_the_file_and_go_when_it_is_erased` (`crates/api/tests/video_citations.rs`: `/v1/ask`,
  a thread's live answer, its stored turn and the thread read; a viewer outside the file's team gets no quote; a
  statement from no file gets none; none once the file is erased).
- `ui: play from a cited moment` (`apps/ui/tests/video.test.mjs`: a cited video source, phone and desktop; a `?t=`
  address; the time parser).
- Also: `the_video_cap_is_a_workspace_setting`, unit tests of ranges, markers, paragraphs and chunk envelopes.

## Cost and what needs Jacob's OK

- Speech: whisper.cpp on the Machine, no per-hour cost; CPU time instead (an hour of video is minutes of
  transcription on 2 shared CPUs with the small model).
- Storage: 3 GB now. A bigger volume (about $3 a month at 20 GB) or an R2 bucket needs his OK.
- Frame descriptions, only if a workspace turns them on: one vision call a frame, up to 60 a video.

## Not done yet

- Done since the first build (2026-12-12): the server images install `ffmpeg`; the Vault sheet shows the player
  (`filePreview` in `Vault.tsx`); the Vault sends a video over 25 MB in parts (`uploadInParts` with `api.send`, which
  carries a development token too), up to 500 MB.
- **A development token session cannot seek far:** `<video>` cannot send a bearer token, so it plays from a
  one-time download link, and a later range request with that link is refused. The cookie session (how people sign
  in) is unaffected.
- **No vision model is wired:** `Files::with_frame_describer` exists, but the worker builds `Files` without one, so
  `describe_frames` has no effect yet (`GET /v1/files/media-settings` says `can_describe: false`).
- **The media settings are read from the environment** (`MediaConfig::from_env`) where the worker builds `Files`.
- Audio files (spec 0213) are read as before, whole and without times; giving them the same timed paragraphs is a
  small follow-up.
- Seconds of speech are not metered (`Metric::TranscriptionSeconds` exists; nothing records it, for audio either).
- Open uploads in parts are not counted against the storage quota until they are completed; the quota is checked
  when one starts and when it completes.
- Done (2026-12-12): **play from a cited moment.** The server fills `quotes` on the citations it sends a reader
  (decision 9); the evidence panel shows "Play from 12:40" under a cited source whose text starts with a time and
  whose file is a video, and opens `/vault/<id>?t=<seconds>`; the player takes the time once, seeks there when the
  video's length is known, and takes it out of the address (so a reload or another tab does not jump again). The
  player seeks but does not start playing by itself.


## Out of scope

- Recording video in the app; meeting-recording connectors; video calls.
- Transcoding for playback (files that Safari cannot play are kept and transcribed, with a
  "download to watch" note).
