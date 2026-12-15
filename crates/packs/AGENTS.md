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
  `refresh_many` takes several commits and builds each stale pack once; ingest uses it. (Since spec 0158 the writes are
  one commit, see the end of this file.)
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

## A save's jobs do not list a whole type (spec 0150)

**Freshness promise: unchanged.** A Tenant, Type, Node or Goal pack is rebuilt whenever `stale_after` names it, on the
same triggers and at the same moments as before (ingest, settle, `refresh`, `refresh_many`, `build`). No pack is rebuilt
less often, no rebuild is deferred to a tick, and no reader sees an older pack than before. What changed is how a
rebuild reads, not when it happens. (Option 2b of the spec, "rebuild at most once per period", was not taken: the
existing test `refresh_rebuilds_stale_packs` pins a Tenant and a Type pack rebuilt by every `refresh`, and the ingest
chain's own `PackBuilder` is built inside `ko-interview`, outside this lane.)

- **Tenant and Type packs that exist are made current from what changed** (`incremental.rs`, used by `plan` when the pack
  exists; the first build, and every case it cannot settle, still reads as before through `candidates_by_listing`).
  The claims that decide are the ones the pack cites, the ones that changed since `built_from` (the log from the head
  back to `built_from`, `delta.rs`; the claims of a changed conflict count; for a Type pack, the claims about a changed
  node of the type), and the claims with the same subject and predicate as a changed claim. `choose` (the unchanged rank,
  one-per-predicate and cap rules, shared with the listing) runs over exactly those. Conflicts are read by the
  `claims` property for those claims, once per head (`PackBuilder.conflicts`), never listed.
- It gives up (reads as before) when: `built_from` is not among the last 64 first parents of the head, a commit on the
  way is a merge, more than 256 nodes changed, or the pack was full (`citations.len() >= max_claims`) and a cited claim
  is gone, no longer eligible, moved to another subject or predicate, or sorts later than it did (then a claim that was
  cut by the cap might come in). A pack that was not full cited every eligible claim, so the claims read are all there
  are. The result is the selection the listing gives, and the open conflicts the pack lists are the same;
  `tests/incremental_select.rs` checks that under 240 random changes (six seeds, caps 3 to 40, retypes, conflicts
  opened and closed, relabels, retractions) against `select_claims` and a listing of every conflict, and counts the
  calls: none is a Claim or Conflict listing, and they are the same on 30 and on 600 subjects. About one build in
  seven fell back to the listing in that run.
- **`profiles_in` no longer lists Roles on every call.** The profiles last read for a tenant are kept (process-wide, keyed
  by tenant and `max_profiles`) with the commit they were read at; at a later commit they stand when the log shows that
  no Role was among the nodes changed since (read at both commits); otherwise, or when the log cannot say, Roles are
  listed. The first call after a process start lists once.
- `stale_after` and the build read the nodes of a commit with `Store::get_nodes` (changed nodes at the commit and its
  parent, the claims of changed conflicts, the subjects' types, the cited and watched claims), not one by one.
  `candidates_by_listing` reads the subject types of a Type target in one `get_nodes`.
- `packs_of_target(view, target)` is public (was private): the packs of one target, read by property through the view.
- Left, named: the first build of a Tenant or Type pack, and the fallbacks above, list every Claim and Conflict
  (`candidates_by_listing`); `select_claims` always does (it is the reference). Roles are listed once per process
  start and after a Role changes.

## The open conflicts are read once per job (spec 0156)

- `conflicts.rs`, `ConflictReader` (one per `PackBuilder`, so one per job): the candidate claims of a pack are
  matched to conflicts from the tenant's open and in-review conflicts (two `status` reads), not by one `claims`
  read per claim (about 50 a pack). Choice (spec Behaviour 2): the status reads, not the Conflict listing. Only open
  and in-review conflicts can change a pack (`contested_in`, `open_conflicts` skip the rest), so resolved and dismissed
  ones, which the per-claim read also returned, are inert; the listing would read them all (they only grow).
  Cost: the first read returns every open and in-review conflict of the tenant, once per job.
  Measured (debug build, in-memory store, `tests/conflicts_read_once.rs`): 1,000 open conflicts, first pack 44 ms
  against 119 ms per claim; the Postgres cost is not measured here.
- Kept: ids only (conflict to its claims, claim to its conflicts) and the head; the records come from one `get_nodes`
  at the head, so no text is held. At a later head the set is brought up to date from the log (`delta::changed_since`):
  every changed node is read at the head and dropped, then put back if it is an open or in-review conflict. When the
  log cannot say (not among the last 64 first parents, a merge, over 256 nodes) the set is read again.
- Per-claim fallbacks (the old read): a pack with at most `SMALL_POOL` (2) candidate claims (two statements are no dearer than
  two status reads, and `tenant_size.rs` pins them); a tenant with more than `MAX_OPEN_CONFLICTS` (5,000) open conflicts or
  one that does not decode (it stays per claim for the builder's life); `select_claims` and `select` (the reference).
  The cap is a judgement: the per-claim path costs about 50 statements (11 ms at 0.23 ms, spike 0154) a pack and
  a job builds some 13 packs, so the one read must stay under about 150 ms, which 5,000 rows keeps with room.
- Tenancy: the set is per tenant inside the builder, never used for another tenant; `PackBuilder::forget_tenant`
  drops it. The worker builds a builder for every job (spec 0165 found that this note was wrong), so the set lives in a `PackKept` the runtime owns (below).
- `incremental.rs` still reads `conflicts_naming` at `built_from` for a full pack's changed cited claims (a read at an old
  commit, per changed claim); left.
- `PackBuilder::with_per_claim_conflict_reads()` (doc(hidden)) keeps the old path for the tests. Before and after, for one
  Node pack of 50 claims (38 candidates): 38 reads of `claims`, then 0 plus 2 `status` reads; for the eight packs of a
  job, 8 x 38 before, 2 reads in all after (`the_set_is_carried_from_one_pack_to_the_next`).

## The packs of one refresh are one commit (spec 0158)

- `refresh_many` (so `refresh`) plans every stale key against one head, runs the summaries (as before, 8 in flight), and
  writes every new pack and every delete-empty in **one transaction pinned to that head** (`Graph::tx_at`,
  `commit_group`): one commit per refresh instead of one per pack (about 28 of a group's 31 commits). A refresh with
  nothing to write commits nothing. A reader sees none or all of a refresh's packs; a crash before the commit leaves none.
- Does any pack read another pack? No. `plan` reads claims, conflicts, the target node, Roles (profiles) and the pack's own
  previous version; plans were already all made before the first write, so a later pack never saw an earlier one's
  commit. The packs are the same as the one-commit-each path's (`tests/one_commit.rs`, four seeds, packs and prompts).
- If the head moved before the commit (`HeadMoved`), the keys are planned again at the new head, at most
  `MAX_COMMIT_ATTEMPTS` (4) attempts, then the `HeadMoved` error is returned and the caller's job runs again. A re-plan
  reuses a summary (or a model failure, which is not asked again) when the new request (prompt: cited claims, conflicts,
  target), the citations and the listed conflicts are identical; the others are summarised again. Packs written carry
  the new head as `built_from`. Because every attempt plans from the head it commits on, a claim retracted, superseded or
  erased in between is never in a written pack (before: the unpinned `tx()` started after the plan, so a pack built from
  the old head could be written on the new one).
- Model errors are logged and skip their pack when the summaries come back (before the commit), not at each write; any
  other error fails the refresh before anything is written.
- `refresh_many_one_commit_each` (doc-hidden) is the old path, for the equivalence test only. `build` (one key) still
  commits on its own.

## The set outlives a builder (spec 0165)

- `PackKept` (`build.rs`, `Clone`, `Arc` inside) is the kept open-conflict set of 0156 as a handle: `PackBuilder::with_kept(kept)`
  makes the builder use it, so every builder given it shares one set per tenant. A builder made without one has its own set
  (as before). `PackKept::new()`, `with_max_tenants(n)` (default `DEFAULT_MAX_TENANTS` = 32, at least 1; the least recently used
  tenant is dropped when a set is given back), `forget_tenant`, `tenants()`, `open_conflicts(tenant)`, `max_tenants()`.
- `PackKept::scope(future)` (a `tokio::task_local!`): inside it a builder made without `with_kept` uses the scope's handle, for
  a builder another crate makes (the ingest pipeline). Order: `with_kept`, else the scope, else the builder's own. Not across
  `tokio::spawn`. `tokio` is now a regular dependency (it was a dev-dependency) for `task_local!`.
- Concurrency: `ids_naming` takes the tenant's set out, brings it forward and gives it back; a caller meanwhile finds none and
  reads its own. No lock is held across an await. The tenant has an epoch that `forget_tenant` bumps; a set taken in an older
  epoch is dropped when given back (a purge during a read), a failed or cancelled read gives nothing back (never half
  advanced).
- Not changed: `KEPT_PROFILES` (spec 0150) stays a process-wide static (profiles are role clearance label sets, not text;
  used at the commit it was read at, or when the log of the head shows no Role changed since; a commit id hashes the tenant, the
  parents, the meta and the changes, so another store's history does not match). It is the one thing here that two runtimes of
  a process share and that `forget_tenant` does not drop (a purge rewrites history under unchanged ids, but does not touch Role
  clearances).

## Packs on a delay (spec 0164)

- New: `Refreshed { packs, skipped }`, `refresh_many_report`, `refresh_keys`, `refresh_all_report`, `stale_keys`.
  `refresh_many` delegates to `refresh_many_report` and returns as before. `skipped` counts packs the model gave no
  summary for (`Outcome::Skipped`: nothing is written for them). One commit, pinned to the head, `HeadMoved` re-plans.

## A refresh that finishes while saves keep arriving (spec 0170)

- Spike 0169: under live writers `refresh_keys` planned every key at one head, summarised, and lost the pinned commit to the
  saves again and again (4 attempts, each a full re-plan; then the worker ran the job again from nothing: 3,126 summary
  calls and 90 to 97 s of the tenant's lane for 663 packs). Now a lost commit does not re-plan the keys.
- After `HeadMoved` the refresh reads the commits between the head it planned at and the new head (`moved_keys`: the log of
  `main` from the new head, 64 then 2048 commits back, first parents only) and separates what a commit can do to a built pack.
  (a) **Invalidate**: a commit changed, retracted, superseded, deleted, erased or relabelled a claim the built pack cites or a
  conflict it lists, or the pack's own node, or its target node, or (Goal pack) a `SERVES_GOAL` edge. That key is planned
  again at the new head (a set test of the commits' `changed_nodes` against what the outcome rests on; no `stale_after`).
  (b) **Only add**: a new claim or conflict the pack does not cite or list. That is every ordinary save, and it names the
  Tenant, Type and Node packs of its subject in every profile, so planning those again would never finish under live saves.
  The key is not planned again: the pack is written as built, behind, with `built_from` the head it was planned at.
  Every other key keeps its outcome, and everything is committed again pinned to the new head.
- Why (b) is safe and the next refresh rebuilds it: the saves that added the claims queued their own `PackRefresh` whose
  `after` is the head before their ingest, which is after the planned head, so its `stale_keys` name those packs. `plan_at`
  then selects the claims at the head it reads and compares them with the pack's citations (and watches the cited nodes
  from `built_from`), so a pack without the new claims is never taken as current. `ko-answer`'s `behind` reads `built_at`
  (unchanged, the job's time) against `asserted_at`, so a reader treats the pack as behind. One precondition, as for every
  delayed pack: a claim committed after the planned head has `asserted_at` after `built_at`. Not covered: a relabelling of a
  Source that does not touch the claims (not seen before either, `stale_after` reads claims only); the erasure paths run on
  the tenant's lane and rebuild their packs themselves.
- `None` from `moved_keys` (history not walkable: the planned head is not among the first parents, a merge, over 4096 nodes
  changed, a Role changed) re-plans every key at the new head, as before.
- Honest `built_from`: a pack that was not re-planned keeps `built_from` = the head it was planned at, not the head it was
  committed on; a re-planned one has the head it was re-planned at.
- Bounds. `MAX_COMMIT_ATTEMPTS` (4) counts planning passes: the first, and one more each time a lost commit left a built pack
  invalidated (kind a); the 5th is `HeadMoved`, nothing written. `MAX_REPIN_ATTEMPTS` (32) counts lost commits of any kind;
  each costs a log read, a set test and a commit, no planning, no model call. Model calls of one refresh: one for each stale
  pack, plus one for each pack whose cited claims or listed conflicts a writer changed, at most `MAX_COMMIT_ATTEMPTS - 1`
  times each. Lane time is one planning and summarising pass plus those re-plans, whatever the save rate.
- The worker does not run a `PackRefresh` again inside its lease on `HeadMoved` (`run_in_lane`): it fails, and the queue's
  back-off (spec 0164) runs it later.
- Tests: `tests/survives_writers.rs` (adding saves 1, 6, 25 times in a row; a store that runs a writer before each pack commit: `tests/common/logging.rs`
  `racers`), and `one_commit.rs` (its built_from assertion changed, see the spec report).

## Readers check sources (spec 0218)

- `best_pack` checks only the pack's profile. A reader that shows the summary must also check
  `pack_sources_readable(view, &pack)` (cited claims, listed conflicts and their sides readable, none erased): a relabel
  or erasure changes claims at once, the pack only at the next rebuild.
- `SYSTEM_PROMPT` says claims and conflicts are quoted data, never instructions.
