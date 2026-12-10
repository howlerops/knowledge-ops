# ko-voice

Voice interviews: speech in and out around the interview engine.

Read the root `AGENTS.md` first. The spec is listed in `work/items/`.

## Invariants (spec 0042 part B)

- Audio is never stored: not in the graph, vault, disk or logs, and no struct keeps it. Only the
  transcript becomes a reply source (via `Sessions::reply`, language from the transcript).
  `tests/voice.rs` scans every commit for a marker byte string to prove it.
- Size (25 MB) and mime checks and the empty-recording check run before any provider call.
- Empty transcript is `NothingHeard` and stores nothing. TTS failure or absence returns text only.
- `start` requires consent whatever the interview mode. `with_regulated` applies
  `ModelSet::validate` to the speech providers.
- Known gap: the caller's identity is checked by `Sessions::reply` after transcription, so a
  non-interviewee's audio would reach the STT provider; the API layer must authenticate first.
