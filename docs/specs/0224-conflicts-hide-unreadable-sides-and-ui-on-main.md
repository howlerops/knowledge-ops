# 0224: The conflicts list leaves out a conflict with a side you can't read; app tests run on deploy requests

- **Wave:** 117
- **Crates:** `ko-api` (`views.rs`), workflows `ui.yml`, `deploy-fly.yml`, `deploy-edge.yml`
- **Depends on:** 0218 (answers leave out sources the asker can't read), 0215 (deploys wait for green CI)
- **Plan reference:** the two open items of the 2026-12-14 deploy report

## Goal

1. A conflict's summary was written from both statements when it was found, so it quotes both
   sides. `GET /v1/conflicts`, `?count=1` and the MCP tool `list_conflicts` showed that summary to a
   member who may read only one side (a file restricted, or a claim relabelled, after the conflict
   was found): the hidden statement leaked through the summary. Now a conflict with any side the
   caller may not read is left out of the list, its pages and its count, as an answer leaves it out
   (spec 0218). The sides are still read once for the whole list.
2. The deploy gate (0215) waits for a `ui` run on the deploy commit, but `ui.yml` never ran on a
   push to `main`, so a deploy from `main` could not pass. `ui.yml` now also runs on any push that
   changes `deploy/fly/deploy-request` or `deploy/cloudflare/deploy-request`; such a run never
   commits screenshots back (only a push of `apps/ui/tests/ui-request` does).

## Files

`crates/api/src/views.rs`, `crates/api/tests/conflicts_list_cost.rs`, `.github/workflows/ui.yml`,
`.github/workflows/deploy-fly.yml` and `deploy-edge.yml` (comments), `docs/DEPLOY-FLY.md`, this
spec, `work/items/0224.toml`.

## Acceptance

- `conflicts_list_cost`: `GOLDEN_MEMBER` re-recorded: the member no longer sees position 1 (a
  confidential side); `paging_and_the_count`: the member's list and count are 9, without position
  1; the count reads the sides once (`get_nodes` 1); the list still reads them once.
- A deploy commit on `main` gets `ci` (push to main) and `ui` (push of a deploy request) runs.
  UNVERIFIED until a deploy from `main` runs; on the branch, the deploy commit now gets two `ui`
  runs (push and pull request) and the gate needs both green.

## Out of scope

- The conflict detail and resolve routes take an id; they return no summary.
- Protecting `main` (an owner setting).
