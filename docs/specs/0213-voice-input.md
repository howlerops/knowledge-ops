# 0213: Voice input in the composer and interviews

- **Wave:** 115
- **Crates:** `ko-stt-local` (new: whisper.cpp inside the server), `ko-api` (one route, feature `local-stt`), `ko-voice` (shared checks), `apps/ui` (host recorder, composer and interview mic)
- **Depends on:** 0042 (index voice), 0051 (upload vault), 0209 (sign-in), 0212
- **Plan reference:** `docs/adr/0004-nsh-web-spike.md` ("Microphone capture: gap"), `docs/specs/0042-index-voice.md`
- **Status:** built (2026-12-12). Decided: open-source speech-to-text inside the server, no hosted
  API. The model file's sha256 is pinned in the Dockerfiles (see Decision).

## Goal

A person can hold or tap a mic button in the Ask composer (and in an interview answer, and the
document editor's composer) and speak instead of typing. The words appear in the box for them to
read, fix and send. Nothing is sent on their behalf.

## What already exists (read before building)

- The server can already turn speech into text: `ko-models` has `OpenAiCompatStt` (any
  OpenAI-compatible `/v1/audio/transcriptions`, verified with `whisper-1` and
  `gpt-4o-transcribe`), configured by `KO_STT_BASE_URL`, `KO_STT_MODEL` and `KO_STT_API_KEY`
  (`crates/api/src/config.rs`). `ko-voice` holds the 25 MB cap and the accepted container
  types. The interview voice route (`POST /v1/interviews/{id}/voice`) and audio uploads in the
  Vault (`crates/files/src/files.rs`, `transcribe`) both use it, with workspace quotas and the
  regulated-workspace check.
- The live app has no speech provider set (no `KO_STT_*` on Fly), so today an audio upload says
  "no speech-to-text provider is set up".
- The UI cannot record: nsh 0.8 has no audio capture in TSX (ADR 0004). The interview screen
  asks for a recording chosen from the device's files.
- The page host (`apps/ui/host.js`) already exposes `call()` to the app; it has no functions yet.

## Decision: record in the page, transcribe inside the server with whisper.cpp

Jacob's decision (2026-12-12): no hosted API (no Groq, no OpenAI). Speech-to-text is open source
and runs in the server process: whisper.cpp through the `whisper-rs` crate (0.16.0, which builds
whisper.cpp 1.8.3 from source), in the new crate `ko-stt-local`, behind ko-api's cargo feature
`local-stt` so ordinary builds do not compile C++. `KO_STT_LOCAL_MODEL=<path to a ggml model>`
turns it on and takes precedence over `KO_STT_BASE_URL` (which still works for a self-hosted
OpenAI-compatible server). The provider reports itself as self-hosted, so regulated workspaces
may use it. No key, no outside service, no cost per minute.

**Model: `ggml-base.en-q5_1.bin`** (59,721,011 bytes, from the whisper.cpp project's own
repository on Hugging Face, `ggerganov/whisper.cpp`), bundled in the image and checked against
its sha256 at build time.

| Model (ggml, whisper.cpp repo) | File | Why not / why |
|---|---|---|
| tiny.en q5_1 | 32 MB | Clearly more word errors than base (OpenAI's paper and whisper.cpp's own tables); saves only 27 MB |
| **base.en q5_1** | **60 MB** | English, which the app is; good enough for dictation that the person reads before sending; fits 2 shared CPUs (below) |
| base.en q8_0 | 82 MB | Same accuracy class as q5_1 at more memory and no faster |
| small.en q5_1 | 190 MB | Better, but about 4.5 times the encoder work of base (12 layers of 768 against 6 of 512): over 10 s for a short clip on 2 CPUs |

English only (`.en`): the app's interface and its people write English; a multilingual model of
the same size is less accurate on English. Changing the model is the build argument
`WHISPER_MODEL` plus its sha256.

**How it runs.**
- The model loads on a thread of its own once the server is listening (the start mark
  "listening"), so a wake is not slowed by it. Its end is logged as the start step
  `speech model loaded` with its milliseconds (a log line, not in `last-start.json`, which is
  written when the server starts listening). A transcription that arrives first waits for the
  load, at most 60 s, then answers 503 `speech_busy`.
- One transcription at a time (a semaphore; the next waits up to 120 s, then 503), with as many
  threads as the Machine has CPUs.
- Audio: `audio/wav` (PCM 8/16/24/32-bit or float, any rate and channels) is read in the server,
  mixed to mono and resampled to 16 kHz. The page always sends 16 kHz mono WAV (it converts the
  recording before upload), so ffmpeg is not on the normal path. Any other accepted container is
  decoded by `ffmpeg` from stdin to stdout (16 kHz mono s16le, 60 s timeout); without ffmpeg on
  the PATH it is 415 `unsupported_audio`. The images install ffmpeg.

**Measurements (2026-12-12, this build machine, Intel Xeon 2.1 GHz, whisper.cpp built as in the
image: AVX2/FMA/F16C, no AVX-512).** The real model could not be downloaded here
(huggingface.co is not reachable from this machine), so these are from a model file with
base.en's exact tensor shapes and q5_1 types and random weights (59,721,612 bytes, made from the
vocabulary-only test model of the whisper.cpp repository). The work per window does not depend on
the weights, so load time, memory and encoder time carry over; the decoder is timed per token and
the transcription estimated as mel + windows × encoder + tokens × step, at 2.7 tokens a second of
speech (jfk.wav: 11 s, 27 tokens). `crates/stt-local/examples/bench_parts.rs` measures this;
`examples/bench.rs` measures a whole transcription with a real model and file.

| | 4 threads | 2 threads, pinned (`taskset -c 0,1`) | 1 thread |
|---|---|---|---|
| Model load (file in page cache) | 85 ms | 92 ms | 74 ms |
| Resident memory after load | 106 MB | 106 MB | 106 MB |
| Peak resident memory (during a window) | 247 MB | 247 MB | 247 MB |
| Encoder, one 30 s window | 1.37 to 1.50 s | 2.62 to 3.07 s | 5.1 to 5.6 s |
| Decoder, one token | 3.0 ms | 4.3 to 5.6 ms | 11.5 ms |
| **11 s clip (jfk.wav length), estimated** | **1.5 s, RTF 0.14** | **2.8 to 2.9 s, RTF 0.26** | 5.5 s, RTF 0.50 |
| **60 s clip, estimated** | **3.4 s, RTF 0.06** | **6.1 to 6.3 s, RTF 0.10** | 12.2 s, RTF 0.20 |

A clip of up to 30 s costs one full window, so short clips cost about the same as 30 s ones.

Whole transcriptions through `LocalStt` (`examples/bench.rs`) on the same random-weight model, as
a check of the full path: jfk.wav (11 s) took 2.3 s with 4 threads and 4.1 s with 2 threads
pinned; jfk.wav six times over (66 s) took 17 s and 25 s. These are pessimistic: with random
weights the decoder writes nonsense, falls back to higher temperatures (decoding again) and ends
windows early, so the 66 s clip was encoded as 9 windows instead of 3. Real speech should land
between the estimate and these. The real-model numbers are still to be measured:
`cargo run --release -p ko-stt-local --features whisper --example bench -- ggml-base.en-q5_1.bin
jfk.wav 2` under `taskset -c 0,1`, and the `transcribes_with_a_real_model` test with
`KO_TEST_WHISPER_MODEL` and `KO_TEST_WHISPER_AUDIO` set.

**Fit on the live Machine (Fly `shared-cpu-2x`, 2 GB).** Memory: about 250 MB at the peak of a
transcription, one at a time, beside the server; fits. CPU: the 2-thread row is the expectation,
about 3 s for a short dictation. **Fly's shared CPUs can be slower than these numbers**: a shared
vCPU is a time slice of a host core and is throttled when the Machine uses more than its share
for a while, and the host's CPU model is not known in advance. A transcription is a burst of a
few seconds, which shared CPUs usually allow, but under throttling expect up to about twice
these times. Measure on the Machine after deploy (`bench` with the real model) before promising
a number. While a transcription runs, the server's other requests share the 2 CPUs.

**Wake time.** Unchanged: the port opens and the server marks "listening" before the model is
read. The image grows by the model (60 MB) and ffmpeg with its libraries (Debian's package,
roughly 100 to 150 MB unpacked).

Hosted options were dropped by that decision (they sent audio to a vendor and cost money);
browser speech recognition sends audio to Apple or Google; Whisper in the browser is a 40 to
150 MB download and slow on an iPhone.

## Files you own

- `apps/ui/host.js`: a recorder behind `call("record.start" | "record.stop" | "record.cancel")`.
- `apps/ui/src/ui/Mic.tsx` (new), `apps/ui/src/ui/Composer.tsx`, `apps/ui/src/screens/Interview.tsx`,
  `apps/ui/src/api/client.ts`, `apps/ui/src/state/*` as needed.
- `crates/stt-local/**` (new crate `ko-stt-local`), `crates/api/src/speech.rs` (new),
  `crates/api/src/lib.rs` (route), `crates/api/src/config.rs` (`KO_STT_LOCAL_MODEL`),
  `crates/api/Cargo.toml` (feature `local-stt`), `crates/voice/src/lib.rs`.
- `crates/api/src/ui.rs`: only a `Permissions-Policy: microphone=(self)` header on UI responses.
- `deploy/fly/fly.toml`: `KO_STT_LOCAL_MODEL` only. The server Dockerfiles (`deploy/docker/`,
  `deploy/fly/Dockerfile.server`): whisper.cpp's build tools, the model download with its sha256,
  ffmpeg, and the build with the feature. `.github/workflows/ci.yml`: one step for the feature.
- Tests under `crates/api/tests/`, `apps/ui/tests/`.

## Behaviour

1. **Spike first (half a day).** Prove that the app can call `host.call("record.start")` and get
   an async result back from `record.stop` (the bytes, or a short-lived handle the host uploads
   itself). If nsh cannot return bytes across `call`, the host uploads the recording to the route
   in rule 4 with the bearer token the app passes it, and returns only the transcript. Record the
   finding in `docs/spikes/0213-host-recorder.md` before building the rest. *Done: bytes cross
   as base64; host functions need `capabilities.host` in `nsh.json`, which also has to list what
   the app was allowed before (see the spike).*
2. **Recording.** The host uses `getUserMedia({audio:true})` and `MediaRecorder`, picking the first
   supported type of `audio/webm;codecs=opus`, `audio/mp4` (Safari), `audio/ogg`. It stops at
   120 s or 24 MB, whichever comes first, and releases the microphone at once on stop or cancel.
   *Built with a fourth function, `record.status` (elapsed time, level), and the page converts the
   recording to 16 kHz mono 16-bit WAV before it hands it to the app (an `OfflineAudioContext`),
   so the server needs no ffmpeg for it; if the conversion fails the original container is sent.*
3. **Mic button.** In the composer beside Send: tap to start, tap to stop (and hold to talk, stop on
   release). While recording it shows elapsed time and a level meter, and Cancel. Contrast meets
   the 0210 rules (4.5:1 text, 3:1 edges and icons) in light and dark. If the browser refuses the
   microphone, the composer says so in one line and keeps working by typing.
4. **Route.** `POST /v1/speech/transcribe` with the audio as the body and its `Content-Type`.
   Same checks, in the same order, as the interview voice route: signed in, accepted type,
   declared length, workspace quota (`Use::ModelCall`), a provider set, the regulated check, then
   read the body bounded by `MAX_AUDIO_BYTES`. Answers `{text, language}`. No audio and no
   transcript is stored. *Found while testing: when the server's models include a vendor, a
   regulated workspace's runtime refuses to load at all (`ModelSet::validate` in the worker
   runtime), so such a request fails with 502 `model_unavailable` before the route's own 403
   `not_permitted_in_regulated_mode`; either way the audio never reaches the vendor. Local
   whisper.cpp is self-hosted, so regulated workspaces can use it.*
5. **Into the box, never sent.** The transcript is inserted at the cursor in the composer. The
   person sends it. In an interview, the transcript fills the answer box the same way, replacing
   the "choose a recording" path (that path stays as a fallback).
6. **Errors** read plainly: no provider set ("Voice isn't set up for your workspace yet"),
   nothing heard, too long, the provider is down (keep the recording, offer Try again).
7. **Wake.** If the Machine is asleep, the route waits behind the early port (spec in `early.rs`);
   the mic button does not block on it, and the box shows "Turning your words into text".

## Acceptance tests

- `speech_route_checks_in_order` (type, size, quota, no provider, regulated) with the mock STT.
- `speech_route_stores_nothing`: no file item, no audio bytes on disk after a call.
- `ui: mic records with a fake device and fills the composer` (Playwright
  `--use-fake-device-for-media-stream`), light and dark screenshots, contrast assertions.
- `ui: refused microphone leaves typing working`.
- One live check on Jacob's iPhone after deploy, reported plainly.

## Cost

- No account, key or price per minute. The cost is the image (about 60 MB of model plus ffmpeg)
  and CPU time on the Machine while someone speaks.
- The sha256 of `ggml-base.en-q5_1.bin` (4baf70dd…dd2f) is pinned in `WHISPER_MODEL_SHA256` in the
  three server Dockerfiles; the image build checks it.

## Out of scope

- Speaking answers aloud (text-to-speech already exists for interviews only).
- Live words while speaking (option C) and wake words.
- Storing voice notes as Vault items (an upload of an audio file already does that).
