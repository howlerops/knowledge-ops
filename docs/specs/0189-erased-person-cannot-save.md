# 0189 (fix): an erased person cannot save; an erased source answers plainly

- **Wave:** 107
- **Crates:** `ko-graph`, `ko-api`
- **Depends on:** 0187
- **Plan reference:** `crates/graph/AGENTS.md` (0187: "what stops new saves by an erased person: nothing")

## Files you own

`crates/graph/**`, `crates/api/src/**`, `crates/api/tests/erased_person.rs` (new),
`crates/api/AGENTS.md`. `crates/worker` is owned by another worker in this wave: describe
any change needed there in your report.

## Problems

1. After `Graph::erase_person` finishes, nothing marks the person as erased. A request
   made as that person (a token still valid, a connector or a file ingested on their
   behalf, an interview they resume) saves a new source that survives until someone
   calls the erase again.
2. Since 0187 a commit that derives from an erased source is refused with
   `GraphError::Vault(VaultError::Shredded)` (`GraphError::is_source_erased()`). The API
   maps that to an internal error (500).

## What to build

1. **A person-erased state in the graph**, written by `erase_person` in the same commit
   as its last round (or in a first commit before the rounds: decide which closes the
   window and say why), readable at a head, and checked by every graph write that
   attributes a new source to a person (the same commit-time check 0187 added for erased
   sources, so there is no window). The refusal is typed and distinguishable
   (`GraphError::is_person_erased()` or the like; ko-api matches `GraphError`
   exhaustively, so prefer not adding a variant unless you also update the API, which is
   in your lane). With this in place `erase_person` should no longer need to hit its
   round bound because of the erased person's own saves: show it with a test.
   Say whether and how an erased person can be restored (for example re-provisioned by
   SCIM): do not build it unless it is trivial; state the current behaviour.
2. **API**: every route that saves on behalf of a person answers a clear client error
   for an erased person (403 or 410 with a stable code such as `person_erased`; choose
   and document), not 500. A write refused because its source was erased answers a clear
   status too (409 or 410, code `source_erased`), on every route that can hit it (saves,
   captures, files, interviews, chat memory). Sign-in as an erased person: state what
   happens today and refuse it if that is a small change.
3. Tests: graph tests with explicit interleavings (a save racing the erase's last
   round), API tests for each route family, no change to what a landed erase writes
   apart from the new marker (document the marker in `crates/graph/AGENTS.md`).

## Acceptance

`cargo fmt`, clippy `-D warnings`, `cargo test -p ko-graph -p ko-api`, also with
`KO_TEST_DATABASE_URL=postgres://ko@127.0.0.1:55432/postgres`.
