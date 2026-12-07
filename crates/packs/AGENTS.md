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

## Selection at scale (spec 0054)

- A claim in an open or in-review conflict is ranked (and tested against `min_probability`) by its
  belief before the conflict penalty: the belief engine's contradiction weight (1.5 log-odds, repeated
  as `CONTRADICTION_WEIGHT` in `build.rs`) is added back. Stored beliefs are not changed.
- Before the remaining room is filled by rank, each (subject, predicate) keeps its strongest claim
  (taken in rank order, at most `max_claims`). `max_claims` still caps the pack.

## Concurrent summaries (spec 0057)

- `refresh`/`refresh_many` plan every stale key first (reads at one head, skips unchanged packs),
  run the summary calls concurrently (at most `MAX_CONCURRENT_SUMMARIES` = 8 in flight, results in
  key order), then write the packs one at a time in key order. A model error skips only its pack.
  `refresh_many` takes several commits and builds each stale pack once; ingest uses it.
- `build` is plan, summarise, write for one key; the single-key path and the batch share them.
- Futures are boxed and collected before `buffered` (see `ko-conflict`'s AGENTS.md for why).

## Summary replies (spec 0060)

- A summary is read from `{"summary": ".."}`, from the schema echoed back
  (`{"type":"object","properties":{"summary":".."}}`, what gpt-5.4-mini often sent), or from a
  bare string; empty text is none. A reply with none is asked for once more, then the pack is
  skipped. The request schema has no `required` list on purpose: the model layer retried on the
  echoed shape (8 or 9 schema_violation retries per run). The system prompt states the shape.

## Cost independent of tenant size (spec 0125)

- `plan` decides "current" by comparing the watched nodes (cited claims, listed conflicts, target)
  by id at `built_from` and at the head (`get_node` twice per watched node, stops at the first
  difference). It never calls `Store::diff`. Same answer as the diff: a node differs exactly when
  the diff would list it.
- `select` lists Conflict once and hands the list to `open_conflicts` (was listed twice).
- Still growing with the tenant, for lack of a `Store` call (see the report of 0125): the Claim and
  Conflict listings in `select_with_conflicts` (a read of claims by scope or subject, conflicts by
  claim); `best_pack` (`view.records::<Pack>()`: a read of packs by target); `stale_after`'s Pack
  listing for existing Goal packs and its Role listing in `profiles_in`; the per-candidate
  `get_node` of a Type target. `tests/tenant_size.rs` pins the calls: when one of these goes
  away, tighten its assertion.

## Reads by property (spec 0129)

- `select` for a Node or Goal target no longer lists Conflict. The claims about the target are found
  first, then the conflicts that name one of them are read with
  `nodes_by_prop(Conflict, "claims", <claim id>)`, once per candidate claim (a Conflict's `claims`
  is a top-level array of id strings, so array containment is the exact test). The result set is
  the one the listing gave: a conflict naming no candidate claim cannot change a rank or a pack's
  `open_conflicts`. No migration: nothing new is stored, old and new nodes have the same shape.
- A Goal target also stops listing Claim: `edges_to(goal, serves_goal)` gives the subjects, and
  `nodes_by_prop(Claim, "subject", <id>)` their claims (`subject` is a top-level id string).
- Tenant and Type targets keep the Claim and Conflict listings (they need claims of many subjects;
  per-claim reads would cost more than one listing). A Node target no longer lists Claim (spec 0137, below).
- Still listing, for lack of a read: `best_pack` (`View` has no by-property read; ko-graph would need
  `View::nodes_by_prop`; the pack's `target` is nested, so a top-level `target_key` prop written by
  `build::write` would also be needed, and packs written before it have none; the pack id cannot
  be probed because a pack may exist for a profile `profiles()` no longer produces), `stale_after`'s
  Pack listing (same reason: Goal packs of any scope or profile are looked for) and `profiles_in`'s
  Role listing. `tests/tenant_size.rs` pins the calls; `tests/read_by_property.rs` pins the answers
  (Node and Goal selection and conflicts against the Tenant listing path; `best_pack` for every
  target kind and a retired profile).

## Node packs read claims by subject and by object (spec 0137)

- A Node target's claims are `nodes_by_prop(Claim, "subject", <id>)` plus
  `nodes_by_prop_path(Claim, ["object", "node"], <id>)`, joined by claim id (a claim that is both counts once) and
  re-checked on the decoded claim (`subject == n` or `object` is `Node(n)`), then filtered as before. `{"object":
  {"value": ..}}` never matches, whatever the value holds. No Claim listing for a Node pack; the sort is total
  (rank, asserted_at, id), so the order of reading does not matter. `tests/node_selection.rs` computes the expected
  selection and cut independently; `tests/tenant_size.rs` pins the calls (same on 10 and 2,000 unrelated claims,
  no `nodes_by_type`).
- Differences from the listing, for malformed data only: a Claim node that cannot be decoded and does not name the
  target no longer fails the pack (the listing failed on any undecodable claim in the tenant); an id stored in a
  non-canonical spelling (upper case) is not found by the index although it decodes to the same id (the writers here
  always write the canonical form).
- Whole-type listings still in this crate: Claim and Conflict for Tenant and Type targets
  (`candidates_by_listing`), Role in `profiles_in`, Pack in `best_pack` (`view.records::<Pack>()`) and in
  `stale_after` (`records_of::<Pack>` for Goal packs). `get_node` per distinct subject for a Type target.

## Packs found by target (spec 0140)

- A Pack stores `target` as `"tenant"` (a bare string), `{"node": "<uuid>"}`, `{"type": "<name>"}` or
  `{"goal": "<uuid>"}`. `best_pack` reads `nodes_by_prop(Pack, "target", "tenant")` or
  `nodes_by_prop_path(Pack, ["target", <kind>], <string>)` through the `View` (same permission check as a
  listing), re-checks the decoded target, and applies the unchanged clearance check on `label_set` and the
  unchanged tie-break. Every target shape is read exactly; no Pack listing. A Pack of another target that
  does not decode no longer fails the call (the listing decoded every Pack).
- `stale_after` no longer lists Pack. It needed only: is there a Pack (any scope or profile) whose target is
  Goal(g) for a goal node the claim's subject is or serves? That is one `nodes_by_prop_path(Pack,
  ["target","goal"], <node>)` per distinct subject goal node, at the commit, cached for the call
  (`goal_pack_of`). Same keys as before.
- Whole-type listings still in this crate: Claim and Conflict for Tenant and Type targets
  (`candidates_by_listing`), Role in `profiles_in` (needs a read of every role's clearances; there is no
  smaller exact read), `get_node` per distinct subject for a Type target. No Pack listing remains.
- `tests/pack_reads.rs` pins the calls (same on 10 and 2,000 unrelated packs, no `nodes_by_type Pack`) and the
  answers against an independent computation. The spec-0125 and 0129 notes above that say `best_pack` and
  `stale_after` list Packs are superseded.
