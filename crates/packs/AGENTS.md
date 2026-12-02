# ko-packs

Pre-built summaries per scope and label set; invalidation.

Read the root `AGENTS.md` first. Spec: `docs/specs/0013-packs.md`.

## Commands

    cargo test -p ko-packs
    cargo clippy -p ko-packs --all-targets -- -D warnings

## Invariants

- Leak safety lives in selection (`build::select`): a claim is cited or sent to the model only
  if it is Active, has the key's scope in its scopes, labels a subset of the profile and
  probability >= `min_probability`. Conflict summaries additionally need labels within the
  profile and (empty scopes or the key's scope). A target node's name is sent only when the
  node itself fits the profile and scope. Nothing else reaches the model.
- Every builder entry point (`profiles`, `select_claims`, `build`, `stale_after`, `refresh`)
  reads through `Graph::system_store`, so all need a system ctx (`Graph(NotSystem)`).
  Readers use `best_pack(view, ..)`, which only sees what the view's principal may read
  and also requires full clearance for `label_set`.
- A pack is a node with `labels = profile`, `scopes = {scope}`; its id is UUID v5 of
  (scope, target, profile), so rebuilding overwrites in place. Written on `main` with
  `Cause::System { job: "packs" }`.
- `stale_after` ignores Pack nodes (no rebuild loops), considers both the new and the previous
  version of each changed claim/conflict, and returns Node (subject and object node), Type,
  Tenant and already-existing Goal pack keys. `PackKey` has no `Ord`; sort with `sort_key`.
- `build` skips the model when citations and open conflicts are unchanged and none of the
  cited claims, listed conflicts or target node changed since `built_from` (store diff).
