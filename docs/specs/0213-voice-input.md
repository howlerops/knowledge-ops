# 0213: Voice input in the composer and interviews

- **Wave:** 115
- **Crates:** `ko-api` (one route), `ko-voice` (shared checks), `apps/ui` (host recorder, composer and interview mic)
- **Depends on:** 0042 (index voice), 0051 (upload vault), 0209 (sign-in), 0212
- **Plan reference:** `docs/adr/0004-nsh-web-spike.md` ("Microphone capture: gap"), `docs/specs/0042-index-voice.md`
- **Status:** proposed, waiting on Jacob's choice of provider and his OK on its price. Nothing is built.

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

## Decision: record in the page, transcribe on the server through a hosted API

| Option | Accuracy | iPhone latency for a 15 s clip | Cost | Fit with one Machine that sleeps |
|---|---|---|---|---|
| **A. Hosted Whisper (Groq `whisper-large-v3-turbo`)** (recommended) | Whisper large v3 class | Upload plus about 0.5 to 1 s | $0.04 an hour of audio (Groq's model page, read 2026-12-12) | Good: no model on the Machine, wake time unchanged |
| B. Hosted OpenAI `gpt-4o-mini-transcribe` | Slightly better on noisy audio by OpenAI's claims | About 1 to 2 s | Billed by audio tokens ($1.25 per million, OpenAI's model page); a few tenths of a cent a minute | Good, same as A |
| C. Browser speech recognition (Web Speech API / `nsh-extra` Speech) | Varies by browser; Safari uses Apple's service, Chrome uses Google's | Live words while speaking | Free | Good, but audio goes to Apple or Google, regulated workspaces cannot control it, and it needs the `nsh-extra` crate |
| D. Whisper in the browser (WASM, e.g. whisper-tiny/base) | Tiny/base models are clearly worse | 40 to 150 MB model download, slow on iPhone | Free | Poor on phones; CSP would need workers |
| E. Whisper on the Fly Machine | Good with small/medium | Several seconds on 2 shared CPUs; loading the model lengthens every wake | Needs a bigger Machine, which costs money | Poor |

A and B use the code that already exists; only the provider settings change. A is the cheapest
by far and the fastest. Switching between A and B later is a settings change.

## Files you own

- `apps/ui/host.js`: a recorder behind `call("record.start" | "record.stop" | "record.cancel")`.
- `apps/ui/src/ui/Mic.tsx` (new), `apps/ui/src/ui/Composer.tsx`, `apps/ui/src/screens/Interview.tsx`,
  `apps/ui/src/api/client.ts`, `apps/ui/src/state/*` as needed.
- `crates/api/src/speech.rs` (new), `crates/api/src/lib.rs` (route), `crates/voice/src/lib.rs`.
- `crates/api/src/ui.rs`: only a `Permissions-Policy: microphone=(self)` header on UI responses.
- `deploy/fly/fly.toml`: `KO_STT_BASE_URL` and `KO_STT_MODEL` only; the key is a Fly secret.
- Tests under `crates/api/tests/`, `apps/ui/tests/`.

## Behaviour

1. **Spike first (half a day).** Prove that the app can call `host.call("record.start")` and get
   an async result back from `record.stop` (the bytes, or a short-lived handle the host uploads
   itself). If nsh cannot return bytes across `call`, the host uploads the recording to the route
   in rule 4 with the bearer token the app passes it, and returns only the transcript. Record the
   finding in `docs/spikes/0213-host-recorder.md` before building the rest.
2. **Recording.** The host uses `getUserMedia({audio:true})` and `MediaRecorder`, picking the first
   supported type of `audio/webm;codecs=opus`, `audio/mp4` (Safari), `audio/ogg`. It stops at
   120 s or 24 MB, whichever comes first, and releases the microphone at once on stop or cancel.
3. **Mic button.** In the composer beside Send: tap to start, tap to stop (and hold to talk, stop on
   release). While recording it shows elapsed time and a level meter, and Cancel. Contrast meets
   the 0210 rules (4.5:1 text, 3:1 edges and icons) in light and dark. If the browser refuses the
   microphone, the composer says so in one line and keeps working by typing.
4. **Route.** `POST /v1/speech/transcribe` with the audio as the body and its `Content-Type`.
   Same checks, in the same order, as the interview voice route: signed in, accepted type,
   declared length, workspace quota (`Use::ModelCall`), a provider set, the regulated check, then
   read the body bounded by `MAX_AUDIO_BYTES`. Answers `{text, language}`. No audio and no
   transcript is stored.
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

## Cost and what needs Jacob's OK

- A Groq account and API key (or an OpenAI key), set as the Fly secret `KO_STT_API_KEY`.
  At $0.04 an hour, 10 people speaking 30 minutes a day each is about $6 a month.
- The live model key today points at z.ai, which is not set up for speech here, so it cannot be
  reused without testing.

## Out of scope

- Speaking answers aloud (text-to-speech already exists for interviews only).
- Live words while speaking (option C) and wake words.
- Storing voice notes as Vault items (an upload of an audio file already does that).
