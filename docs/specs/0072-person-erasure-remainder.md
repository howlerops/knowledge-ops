# 0072: Erasing a person reaches the rest of what they wrote

- **Wave:** 33
- **Crates:** `ko-chat`, `ko-answer`, `ko-skills`, `ko-conflict`, `ko-interview`, `ko-api`
- **Depends on:** 0069
- **Plan reference:** `docs/PLAN.md` §5 "Erasure"; `docs/adr/0014-erasure-in-raw-storage.md`

## Goal

After 0069, `docs/HANDOFF.md` still lists text an erased person wrote that survives:
capture proposals, feedback comments, skill runs they started (inputs and outputs),
resolution notes they typed on a conflict or question, and interview sessions in which
they were the interviewee (their replies and the interviewer's messages, which quote
them). This spec blanks each on `POST /v1/people/{id}/erase`, in commits that carry
`ko_graph::ErasureMark::text`, so the purge removes the older stored versions.

## Files you own

`crates/chat/src/erase.rs`, `crates/chat/src/capture.rs`, `crates/answer/**`,
`crates/skills/**`, `crates/conflict/**`, `crates/interview/src/erase.rs` (new) and
`crates/interview/src/lib.rs` (the `mod`/`pub use` lines only), the person-erase handler in
`crates/api/src/admin.rs`, `crates/api/tests/erase_person_rest.rs` (new), and the AGENTS.md
of each crate you change (your section). Another worker (0073) is editing
`crates/interview/src/session.rs` and `crates/worker/src/tenant/interview_work.rs` at the
same time: do not touch those.

## Behaviour

1. Follow the pattern of `ko_chat::ChatEngine::erase_person_text` (spec 0069): each crate
   that owns a node type offers one function taking `&TenantCtx`, the person and the time,
   requiring `Action::Erase`, returning the blanked node ids and commits.
2. Blanked: every `CaptureProposal` the person made or was offered from their own words;
   feedback comments they wrote; skill runs they started (inputs, outputs, error text);
   resolution notes they typed (the resolution itself stays, with `[erased]` as the note);
   interview sessions where they are the interviewee (all turns of both sides, summaries).
   Ids, times, types, states and edges stay.
3. Claims are not touched here: claims resting only on the person's sources are already
   erased by the existing source erasure.
4. The purge is queued as 0069 does it. After it, no version at any commit, no diff and no
   `search_text` result holds the text.
5. The erase response gains one count per kind (`capture_proposals`, `feedback`,
   `skill_runs`, `resolution_notes`, `interview_turns`). Nothing else changes.
6. Another person's records and another tenant's records are untouched.

## Acceptance tests

- `erasing_a_person_blanks_their_capture_proposals_feedback_and_skill_runs`
- `erasing_a_person_blanks_the_notes_they_typed_and_keeps_the_resolution`
- `erasing_a_person_blanks_their_interview_turns_on_both_sides`
- `the_purge_leaves_none_of_it_in_any_version_diff_or_search` (the scan helper of
  `crates/api/tests/erase_person_text.rs`)
- `another_persons_and_another_tenants_records_are_untouched`

## Out of scope

The UI. Slack-side deletion. Other people's turns that quote the person.
