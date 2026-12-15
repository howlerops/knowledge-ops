# ko-stt-local

Speech-to-text inside the server: whisper.cpp (crate `whisper-rs`) on a ggml model file
(`KO_STT_LOCAL_MODEL`). Implements `ko_models::SpeechToText`, self-hosted.

Read the root `AGENTS.md` first. The spec is `docs/specs/0213-voice-input.md`.

## Invariants

- whisper.cpp is compiled only with the `whisper` feature (ko-api's `local-stt`). Without it the
  crate is the audio decoding alone, so default workspace builds never need cmake or libclang.
  Check both: `cargo clippy -p ko-stt-local --all-targets` with and without `--features whisper`.
- Audio is never stored or logged: the bytes and samples live only for the call. Errors carry no
  audio (ffmpeg's stderr is cut to 2000 bytes, and it never contains samples).
- Loading is in the background and once (`start_loading`, `load_when`); a missing or bad model is
  an error answer (`Http`), never a panic and never a hang (the wait is bounded).
- One transcription at a time, through `gate::SpeechGate` (spec 0216). Live speech (a request)
  goes first and its wait is bounded (503 when it runs out); a job's call (`ko_models::background`)
  waits behind live speech without a bound and never makes live speech answer 503 by itself.
- Sound is read in windows (`limits::windows`, 2 minutes by default); the gate is given up between
  windows, so live speech waits at most one window. Each call has a time limit by its length
  (`limits::TimeLimit`: 30 s plus 1.5 s per second of sound, at most 30 minutes): 504 past it.
- At most `with_max_audio` of sound (30 minutes by default) is decoded for one call: `ffmpeg`'s
  output is read no further and the decoder is stopped (413, `AudioError::TooLong`). Long files
  reach this crate in parts (ko-files), never whole.
- Errors map to HTTP meaning through `audio_error` (415 unsupported, 413 too long, 422 unreadable, 504 too slow)
  and 503 for not loaded yet or busy; the route in `crates/api/src/speech.rs` turns those into codes.
- WAV is read here; any other container goes through `ffmpeg` (stdin to stdout, with a timeout and
  `kill_on_drop`). No ffmpeg: 415, never a guess.
- The real-model test runs only with `KO_TEST_WHISPER_MODEL` (and `KO_TEST_WHISPER_AUDIO` for
  jfk.wav); otherwise it prints SKIPPED. Tests are offline.
