# 0065: Gaps at the surface (withdrawn conflicts, file download, the uploader's own file, voice, Slack follow-ups)

Wave 29. Depends on 0062. Five small faults from `docs/HANDOFF.md`, each with tests.

1. **A withdrawn conflict says so.** A conflict closed because a side was erased or
   corrected is stored `Dismissed` with `closed_reason` (see `ko_conflict::WITHDRAWN_REASON`).
   The conflict JSON of the API gains `closed_reason` (null when none) and the UI's
   conflict list and detail show "Closed: a side was withdrawn" instead of "Dismissed",
   with no resolver named. Mock and real UI tests.
2. **File download with a developer token.** `GET` of a file's bytes works only with a
   cookie session. Make it work with a bearer token under the same policy checks (the
   token's person and clearances), without weakening the cookie path's protections
   (content disposition, no sniffing, no inline HTML). Find out first why it was cookie
   only and keep whatever that protected. Tests for both, and for a token of another
   tenant and a person not cleared.
3. **The uploader can always see their own upload.** A file labelled with a label the
   uploader is not cleared for disappears from the uploader's own list. Decide with the
   policy as written (`crates/policy`, `docs/PLAN.md` §5.3): the uploader keeps seeing the
   file's existence, name and their own bytes, and can delete it; they gain no access to
   perceptions or claims others derive under that label. If the policy as written forbids
   this, do not change policy: make the upload refuse a label the uploader is not cleared
   for, with a clear message, and say so in the report. Tests either way.
4. **The voice reply route is queued like the text one.** `POST /v1/interviews/{id}/voice`
   still does its model work inside the request. Transcription may stay in the request
   (it is the person's words being stored); everything after goes through the same
   interview work job as a text reply, with the same `work` object and `?wait=`.
5. **Slack follow-ups get the 0061 guard.** The Slack surface builds `AskContext` without
   `focus` or `last_subjects`, so a follow-up in a Slack thread is not protected. Fill
   them the way `crates/chat/src/ask.rs` does (read it), within the asker's view.

## Files you own

`crates/api/**`, `crates/slack/**`, `crates/files/**`, `apps/ui/**`. Not `crates/models`,
`crates/worker`, `crates/control` (worker64 is there), not `crates/policy`.

## Acceptance

`./scripts/check.sh` passes apart from the ledger line; both UI suites pass
(`HOME=$S/nsh-spike/home PATH=$PATH:$S/nsh-spike/src/nsh/target/release`,
`S=/tmp/claude-0/-home-user-knowledge-ops/70d0a72b-51db-5108-9036-3b03faf4057c/scratchpad`).
No real-model run is needed. Report per item.
