# ko-graph

Authorized access to tenant knowledge. Every engine above this layer reads and writes through it.

Read the root `AGENTS.md` first. Spec: `docs/specs/0008-graph.md`.

## Commands

    cargo test -p ko-graph
    cargo clippy -p ko-graph --all-targets -- -D warnings

## Invariants

- Tenant reads go through `View`; every node returned has passed `Authorizer::authorize_node`
  (Read) at the view's pinned commit. Unreadable == missing. `out`/`inn` return nothing when
  the anchor node is unreadable and drop edges whose far endpoint is unreadable.
- `search` over-fetches from the store and filters before truncating to `limit`.
- Writes: `Tx::put_node`/`put` require `Action::Write` (labels, scopes, type) at put time;
  `delete_node` is authorized at commit against the stored node. `link`/`unlink` are not
  authorized by themselves (endpoints must exist; the store enforces integrity).
- `Tx::commit` on `main`: Agent/Skill actors and ontology (`OntologyType`/`OntologyRelation`)
  puts or deletes are `BranchRequired` unless the principal is system. Empty tx is `EmptyCommit`.
- `assert_claim` is sync (spec 0123): a write transaction lists no type at start. A claim whose
  sources were all added in the same tx is built at once (policy and scope errors from
  `assert_claim`, as before). A claim citing any other source is held and built at commit, after
  reading each such source once by id at the tx's head (`UnknownSource`, and the policy and
  `UnknownScope` errors that depend on the sources' labels or scopes, arrive from `commit`; explicit
  scopes are still checked in `assert_claim`). `about`/`asserted_by` edges to nodes whose existence
  needs a store read are resolved at commit (missing subject/object are skipped, a missing asserting
  person is `UnknownPerson`).
- `Authorized<T>` is only produced by `Authorizer`; never fabricate one here.
- `system_store` is the only raw store handle and requires `Actor::System`.
- Person nodes carry no scopes (tenant-visible); personal data lives in the person's
  PersonProfile/PersonPrivate scope nodes.
- `tx_at` pins a write to an expected head (`HeadMoved` on commit if it moved). `tx_on_behalf`
  (system ctx only) authorizes as system but records the given actor in `CommitMeta`; the
  main-branch rules (agents/skills, ontology) are evaluated against that actor. Callers must
  have verified the actor is entitled to the write.

## Additions (spec 0032)

- `ScopeKind::People(set)` resolves like any scope; the policy rule (members only, any action,
  no role exception) lives in `ko-policy`. Changing the set means rewriting the Scope node.
  `Tx::ensure_scope` finds a scope by kind, so two `People` scopes with equal members would be
  one: create thread-like scopes with `tx.put(Record::new(Scope { id, .. }))` and a fresh id.
- `Graph::tx_on_behalf_at(system, branch, actor, expected_head)` is `tx_on_behalf` pinned to the
  commit a caller read, so a decision made from a read cannot be written over a newer head.

## Sealed sources and erasure (spec 0039)

- `Graph::with_vault(vault)`: with a vault, a Source written through `Tx::put`/`put_node`/`add_source`
  with `Inline` content is held aside (never in the `ChangeSet`) and, at commit, after every check has
  passed, sealed under key id `source:<source id>` and stored as `SourceContent::Sealed`. So the
  plaintext is in no commit. A Source written as `Shredded` destroys its key at commit (this is how
  connector deletions erase for real). Sealing under an erased source's id fails (`Vault(Shredded)`).
- Reads open: `View` (`node`, `record`, `records`, `nodes_of_type`, `out`/`inn`, `search`) and
  `Graph::open_source(system_ctx, at, id)` return `Inline` when the key exists and `Shredded { at }`
  when it does not. Callers above the graph never see `Sealed`. Anything that reads Source nodes from
  `system_store` directly sees `Sealed` and must go through `open_source` for the content. A sealed
  source read on a graph without a vault is `GraphError::VaultMissing`, never ciphertext.
- `erase_source(ctx, id, now)`: allowed for the source's own author (`Actor::Person`), or when policy
  grants `Action::Erase` (admins; scopes do not apply, labels do), or system. Shreds the key first
  (so a failed commit is retried, never left readable), then one commit on `main`: the source becomes
  `Shredded { at: now }` and every non-retracted claim derived from it whose other sources are all
  gone or shredded becomes `Retracted`. Nothing is deleted; DERIVED_FROM edges stay. Returns the
  retracted claim ids for the caller to settle beliefs and packs. Idempotent (`already_erased`, no commit).
- Old commits keep the ciphertext, and without the key it is unreadable: time travel to before an
  erasure returns `Shredded`, not the text. Sources written before a vault was configured stay in the
  clear in old commits; erasing them only tombstones the head.
- `erase_person(ctx, person, now)`: checks every source authored by the person first, then erases each
  (one commit per source). The Person node stays: the directory entry is not knowledge, so erasing a
  person's knowledge does not remove the person from the directory.
- Search never sees source text: the stored node holds only base64 ciphertext.

## Erasure completeness (spec 0053)

- `erase_source` also redacts, in the same commit, every claim that has no living source left
  (including one already retracted for another reason, which is then not reported again as newly
  retracted): `statement` becomes `ERASED_STATEMENT` (`[erased]`), the object becomes
  `Value(null)`, and the node gets an `erased_at` prop (RFC 3339). The claim keeps its subject,
  predicate, `derived_from` edges and belief. A claim node is "erased" when it has `erased_at` or the
  fixed statement (so a later rewrite of the record that drops the prop stays erased).
- Domain entities (any non-kernel type) are deleted in the same commit when the commit that created
  them has a non-empty `derived_from` made only of erased sources, no living claim is about them and
  no edge other than the `about` edges of erased or retracted claims points at them. Their outgoing
  edges, those `about` edges, and any `Pack` targeting them go with them. An entity made by a commit
  without `derived_from`, or touched by a living source's commit, is kept.
- History: `View` hands out a Claim at any commit in its erased form when the claim is erased at the
  head of `main` (one extra head lookup per claim read). `Graph::diff(system_ctx, from, to)` is the
  ledger diff with the same redaction on both sides; use it instead of `system_store().diff` for
  anything shown to a person. `Graph::erasure_commit(system_ctx, source)` finds the commit that erased
  a source (by its message). `PersonErasure.already_erased_sources` lists the already-erased sources.
- LIMIT, plainly: the old statement bytes still exist in the store's history. A raw store read
  (`system_store`, a backup, a store snapshot or log of old commits) at a commit before the erasure
  returns the original statement and object value; only the views and `Graph::diff` redact. They go
  away only with a store-level compaction. Sealing claim statements under per-source keys, so that
  shredding the key covers them, is the complete fix and is not done. Entity names and claim
  predicates are not redacted; a deleted entity's old node is likewise still in old commits. Text
  search at an old commit can still match words of the old statement (the node returned is redacted).

## Purging erased text from history (spec 0066, ADR 0014)

`purge.rs`. `Graph::purge_erased(system ctx, now) -> PurgeReport` = `plan_purge` (reads the
erasure commits on `main` that have no record yet, and from each commit's diff what it redacted
or removed) then `apply_purge`. Only the system ctx may call any of it (`NotSystem`). Nothing logs
text; reports hold ids and counts.

- Pending/done: one `ErasurePurge` node per erasure commit (id = v5 of the commit id, `internal`
  label, ids/counts/`purged_at_ms` only, no string props so the index never embeds it), written
  last in a commit of its own. No record = pending. `purge_state(ctx, source)` /
  `purge_states(ctx)` give `ErasureState { source, commit, erased_at, purge: Pending | Done{at} }`.
  A second `purge_erased` finds nothing pending and writes nothing.
- Order in `apply_purge`: (1) probe `redacted_commits`; `Unsupported` -> nothing is written, the
  report has `pending_reason`, the state stays pending. (2) read every version of the derived
  types from all commits reachable from any branch head (via `get_commit` parents). (3) decide
  affected versions by content (below). (4) "scrub": live nodes at the head of `main` whose props
  equal an affected version (a pack not rebuilt yet, a conflict, a turn) are rewritten in one
  commit; the purge boundary `before` is that commit (else the head), so the head is clean too.
  (5) `Store::purge_history`. (6) the records. A crash is repaired by the next call.
- Which versions are affected is decided by what a version's own fields refer to, never by
  guessing at text. `DERIVED_TEXT` is the table (type, fields, `Purged`/`Reported`, how):
  Claim (redacted claims: all older versions, statement/object), domain entities removed by the
  erasure (all older versions -> tombstone), Source (older plain `inline` versions of the erased
  source -> the shredded form; sealed versions are ciphertext and left), Pack (citations include an
  erased claim, or target a removed entity), Conflict (claims include an erased claim; the summary
  quotes both sides), Question (spawned_by edge, anywhere in history, to such a conflict; or target
  an erased claim/removed entity), Answer (source erased), Turn (an answer, anywhere in
  `outcome`/`steps`, with a citation of an erased claim: that answer's text and the cited statement;
  and a side chat's bring-back turn, spec 0231, whose `from_side.drew_on` cites an erased claim:
  every `text` in its `outcome`/`steps`),
  ThreadSummary (thread has an affected turn below `through`), CaptureProposal (saved as an erased
  source). Turn and ThreadSummary are matched by JSON shape (`citations[].claim`), because `ko-chat`
  is above this crate; the worker test builds a real `ko_chat::Turn` to keep the two in step.
- Reported, not purged (`DERIVED_TEXT` `Reported`, `PurgeReport.retained`): the person's own turn
  message when it was captured as an erased source, a conflict's human resolution note, interviewer
  messages, and types with no structural link (SkillRun, SlackConversation, Memory, Feedback,
  Document, FileItem).
- Per-version precision uses `VersionPurge { node, old, new }` (exact props), so other versions of
  the same pack/conflict/turn are untouched. Claims and entities use whole-node replacements.
- `PurgePlan::index_nodes()` (redacted claims, removed entities) is what the worker removes from the
  retrieval index before `apply_purge`. `KO_ERASURE_PURGE_DAYS` (`purge_days_from`, default 30) and
  `ErasureState::purge_due(days)` state the period; nothing here enforces it.

## Erasure marks (spec 0068)

- Every erase path writes one `ErasureMark` node (`mark.rs`) in the erasure's own commit: origin
  (`Source`, `Person`, `File`, `Connector`), the sources erased, the nodes blanked. Ids only, label
  `internal`, no scopes, no string prop. The purge reads marks (`Graph::erasures`,
  `is_erasure_commit`); the message "erase source <id>;" is still written and still recognised, so
  erasures made before marks existed purge too.
- Paths: `erase_source` / `erase_source_for(origin)` (source, person, connector deletion) and
  `Files::erase` (adds the file's mark in its own commit; `blanked` = item and document, whose
  every older stored version is rewritten to the props that commit gave them).
- `ErasureRecord` carries kind, sources, blanked, erased_at and the purge status; `purge_due(days)`
  gives the deadline. `ErasureMark::text` marks a person's own words blanked by `ko-chat` and
  `ko-slack` (spec 0069).
- Text that stays after erase and purge: backups, interviewer messages, conflict
  resolution notes, Slack turns kept before spec 0069 (no asker recorded), capture proposals,
  titles/uris of connector items deleted at the source,
  and types with no structural link (SkillRun, Feedback).

## Scope-table cache (spec 0107)

`cache.rs`. Every view and transaction needs the commit's scope table; it is loaded once per commit.

- Key: `(TenantId, CommitId)`, always a resolved commit id (never a branch), so a moving branch is a
  new key and a commit's table, being immutable, never needs refreshing. The tenant is in the key and
  every store read carries the caller's ctx, so tenants cannot see each other's entry.
- Bound: `ScopeCache::new(capacity, per_tenant)`, default 1,024 entries and 128 per tenant, least
  recently used first; a tenant over its share evicts its own oldest entry. Values are `Arc`ed tables;
  `View` and `Tx` share them (`Tx::ensure_scope` copies on write, so the cached table is never changed).
- Purge: a purge rewrites history under unchanged commit ids, so the id alone is not proof. `apply_purge`
  calls `ScopeCache::forget_tenant` before and after `Store::purge_history`: it drops the tenant's entries
  and bumps the tenant's epoch, and an insert from a load that started before the call (older epoch) is
  refused. Test `a_purge_drops_what_was_cached_at_the_same_commit_id` fails without it. Also true today:
  no purge names a `Scope` node, so the table would be the same either way.
- Derived tables (spec 0126): see the next section; the cache is no longer only filled by listing.
- Limits, plainly: the cache lives in a `Graph` and its clones. A caller that builds a new `Graph` per
  request (the worker does, `runtime.rs graph()`) gets a cold cache each time unless it passes one cache
  with `Graph::with_scope_cache` (use one cache per store only; the key does not name the store). A purge
  run through another `Graph` or another process does not clear this process's cache (safe today for the
  reason above). Concurrent first reads of one commit may each load; the first insert wins.
- `Graph::scope_cache()`, `ScopeCache::{len, len_for, forget_tenant}` are public for callers and tests.

## The table of a commit this process made (spec 0126)

`cache::derive_table`, `Graph::note_commit`. Counting test first: 50 `put_doc` commits cost 51 extra
`Scope` listings before the change (the 0124 misses were real), none after.

- After `Tx::commit`, `add_person` and `erase_source` (the commits this crate makes with a change set it
  holds), the new commit's table is the parent's table with the change set's Scope changes applied, cached
  under the new commit id. No listing. The parent's table is the one the tx read at start (`base_scopes`,
  untouched by `ensure_scope`); `add_person` and `erase_source` derive only if the parent's table is
  already cached (they never load one for this).
- Why it equals a fresh load: a listing is the id and kind of every node of type `Scope`. Only a put of a
  `Scope` node, or a put or delete of a node whose id is in the parent's table, can change that set; every
  such change is applied (put Scope: insert or overwrite; delete or put as another type: remove). The
  commit is accepted as derived only if the store reports exactly `[parent]` as its parents (a commit is
  pinned to the head the tx read, so a head that moved is `HeadMoved` and nothing is cached). When the
  change set cannot be shown equivalent, nothing is cached and the next reader lists: a Scope node that
  does not decode or whose scope id is not its node id, or one node id written or deleted more than once
  in one change set (the store's folding order is not relied on).
- Not derived (one listing at the new head, as before): a merge (two parents), a purge rewrite and its
  scrub commit, `bootstrap`, a commit by another process or another `Graph` with its own cache, any commit
  written to the store directly. A cheaper correct check exists with today's trait (`get_commit`: one
  parent, `changed_nodes` small, then `get_node` for each) but it trusts the store's `changed_nodes`
  and the parent's cached table across processes; it is not done.
- Epoch: the tx reads the tenant's epoch before its table; `note_commit` inserts with that epoch, so a
  `forget_tenant` (purge) between start and commit refuses the entry.
- `View::scope_table()` is public (tests compare it with a fresh listing).

## By-property reads and a per-view memo (spec 0139)

- `View::nodes_by_prop(ty, key, value)`, `nodes_by_prop_path(ty, path, value)` and
  `records_by_prop::<T>(key, value)` are `nodes_of_type` restricted to the nodes whose STORED
  property matches (`Store::nodes_by_prop` / `nodes_by_prop_path`, an index on a backend that has
  one), sorted by node id. Every node goes through the same `present` as `nodes_of_type`: an
  unreadable node is missing, a Source is opened, a Claim is redacted if erased. The match is on
  the stored node, so a redacted Claim is still found by its stored `subject` but not by its
  blanked `object`. A non-scalar value is `StoreError::Unsupported`. Tests:
  `tests/view_by_prop.rs` (equal to the hand-filtered listing for member, lead and admin; nothing
  unreadable returned).
- `View::with_memo()` makes the view read each node once (`node` and the by-property reads fill it).
  The memo is in the `View`, which is fixed to one commit and one principal, so it is per request,
  never shared across principals, commits or tenants. A Source is never memoised (its content is
  opened with a key that can be shredded). Use it for one request, not for a view kept for long:
  an erasure after the read is not seen by a remembered Claim. Off unless asked for.

## Text search seam (spec 0143, ADR 0017)

- `TextSearch` (trait, implemented above this layer: `ko_worker::TextIndexing` over `ko-index`):
  `search(ctx, query, types, limit)` returns candidate ids, `committed(ctx, commit)` is told of a commit
  to `main` before the commit call returns (failures are the implementation's to log, never ours).
  `Graph::with_text_search(Arc<dyn TextSearch>)`; none by default; `Graph::text_search()` reads it.
- `View::search` asks it when the view was opened at the branch `main` (`Graph::view`/`view_as` with
  `Ref::main()`), whether or not `main` has moved since: under constant writes a view is almost never
  at the head, and the store's search is the cost the index removes. The index is at the head, so a
  node written after the view opened is dropped (not in the view's commit) and one deleted since is
  not a candidate. Any other view (another branch, a pinned commit) and any graph without one uses
  `Store::search_text`. Either way
  every candidate is read through `View::node`, so permissions and "missing at this commit" are
  decided there; the widening loop is unchanged.
- `committed` is called after `note_commit` by exactly the three commits to `main` that note: `Tx`
  (only when the branch is main), `add_person`, `erase_source` (hence `erase_person`). Not called
  for `bootstrap`, `merge`, the purge's own commits or commits made straight on the store: the
  index catches up from the head before each search.
- `PurgePlan::text_nodes()`: every node an erasure rewrote or deleted, of any type (the text index
  covers every type).

## Reading many nodes (spec 0148)

- `View::nodes(&[NodeId]) -> Vec<Option<Authorized<Node>>>`: one entry per id, in order, equal to `View::node(id)` for
  each (missing or unreadable is `None`, no existence leak). Ids the memo holds are answered from it; the rest (deduplicated)
  go to one `Store::get_nodes`, then each gets the same `present` decision as `node` and is remembered the same way.
- `View::search` reads the candidates of a round through `nodes` (one store call, not one per hit). It reads all
  `fetch` candidates of a round rather than stopping at `limit`; results and order are unchanged.
- Tests: `tests/view_get_nodes.rs` (`nodes_equals_node_for_each_id` incl. a confidential and a private node, with and without
  memo; `one_store_call_for_a_search` with a counting store).

## An erase that loses the head race (spec 0182)

`erase_repin.rs`, `Graph::erase_source_for`. The key is shredded first, in the first read; the commit
is pinned to the head that read used. On `HeadMoved` the erase tries again at the new head, up to
`ERASE_MAX_COMMITS` (256) commits, then returns that `HeadMoved` (no new `GraphError` variant: `ko-api`
matches `GraphError` exhaustively, so a variant needs its mapping first). The key is gone and the node
still sealed, so a repeated call writes the tombstone and the retractions.

- The rule is based on a read set (full table of every read in the `erase_repin.rs` module doc). Every
  id an attempt passes to `get_node`, every node whose edges it lists (anchor), every edge a listing
  returns with BOTH ends, and every type it lists (`Pack`, only when an entity is deleted) is
  recorded. The principal's reads (person, `has_role`/`member_of` edges and role nodes, `reports_to`
  chain) are recorded by `Graph::principal_reading` (`graph.rs`), the one function that builds a principal and
  records what it read (spec 0187; `Graph::principal` calls it with no read set, so the two cannot drift). Use `edges_out`/`edges_in`, never `store.edges_*`, in the erase helpers.
- `unrelated_since`: the commits between the heads form one single-parent chain (scan 64, then
  2048; at most 4096 changes), none has `derived_from` containing the source, none changes (new,
  rewritten, deleted) a node in the read set or a node of a listed type, none changes an edge in the
  read set or with an end in it. Then the same change set is committed pinned to the new head with no
  re-read; anything else, or a log that cannot say, re-reads at the new head (principal, authorize,
  plan, no shred). `false` is always safe. A new read in the erase MUST be recorded or excluded in
  the table, or the rule is wrong.
- `erase_person` authorizes every source first, then erases each; a source that runs out of attempts
  does not stop the others, and the first such error is returned at the end. What was done is learned
  from a repeated call (`already_erased_sources`, and `sources_erased` for the ones that were left).

## Erasure gaps (spec 0187)

- **No knowledge from an erased source.** `Tx::commit_at` refuses a commit that derives from an
  erased source: one named in the commit's `derived_from`, or cited by a `derived_from` edge of the
  change set (`assert_claim`). "Erased" is `Graph::node_is_erased_source`: the node is the tombstone
  (`Shredded`), or it is `Sealed` and the vault has no key (the key goes before the tombstone commits).
  A source this tx writes itself is not checked (a connector deletion writes `Shredded` on purpose).
  The check reads the source at the head the commit is pinned to, just before the store commit that
  pins it (sources a pending claim cites are read once already for labels and scopes: no extra read).
  An erase that lands first moves the head (the writer reads again and is refused), one that lands
  after finds the claims through the `derived_from` edge and retracts them (`erase_repin`).
  Error: `GraphError::Vault(VaultError::Shredded)`, the one a seal under an erased id already gives
  (no new variant: `ko-api` matches `GraphError` exhaustively). `GraphError::is_source_erased()` names it.
- `Graph::erased_sources(system_ctx, ids)` and `Graph::erased_claims(system_ctx, ids)` list which are
  erased at the head of `main`, for a job that wants to drop them early. They are an optimisation; the
  commit check is the guarantee.
- **Writers covered:** everything that commits through `Tx` with `derived_from` or `assert_claim` on an
  existing source: the extractor (ko-interview), the interview and chat capture/memory writers, the files
  extraction. **Not covered:** a writer that commits straight on the store (nothing in this repo does for
  source-derived knowledge); a derivation by another route than `derived_from` (a claim that names a
  source only in text); conflicts and beliefs, which derive from claims and not from sources (ko-conflict,
  ko-belief; the worker drops erased claims from a `Detect` job but their own commits are theirs).
- **`erase_person` lists again** (`ERASE_PERSON_ROUNDS` = 16). Each round lists the person's sources at the
  head the last round committed and erases the ones this call has not handled; a round that finds none ends
  it. A source saved while a round ran is found by the next. After the bound it returns the head-moved
  error (`StoreError::HeadMoved`, no new variant): what was erased stays erased and repeating the call
  finishes. `already_erased` counts sources found erased in the first round only (a later round sees only
  new ones). What stops a new save by an erased person: the marker of spec 0189 (below), not this loop.
  The Person node stays (the directory entry is not knowledge).

## An erased person cannot save (spec 0189)

`person_mark.rs`. `PersonErased` node (`PERSON_ERASED_TYPE`): id = v5 of the person id
(`Graph::person_marker_id`), label `internal`, no scopes, props `person` (array of one id) and
`erased_at_ms` only, so nothing shows or embeds it. Not an `ErasureMark` (it erases nothing, so the
purge ignores it).

- **Where it is written, and why that closes the window.** `erase_person` round 0 lists the person's
  sources and authorizes every one of them (as before), then writes the marker in a commit of its own
  on `main`, then erases. Before-the-rounds, not with the last round: `Tx::commit_at` reads the marker
  at the head the commit is pinned to, immediately before the store commit that pins it. A save that
  read the head before the marker committed either commits first (it is in the round 1 listing and
  erased) or finds the head moved (`HeadMoved`; the writer begins again, reads the marker, is
  refused). Written last, a save could land after the final listing and live until the next call.
  The marker is also written for a person with no sources, and a repeat finds it and writes nothing.
  It is not in `PersonErasure.commits` (those are erasure commits).
- **Who may mark:** the person, the system, or a principal holding `Action::Erase` on a `Person`
  resource (checked after the sources are authorized, before anything is written). A caller who may
  not erase is refused even when the person has saved nothing (`Policy`), which `erase_person` did
  not do before.
- **Which writes check it:** any `Tx` that puts a Source node with `author = Some(p)` and content not
  `Shredded` (a connector deletion's tombstone is an erase, not a save). Checked on `main` at the
  commit's pinned head: no window. Not checked: a Source with no author (a file's extracted text, an
  agent note: the caller's own route must refuse the person first, the API does); every other node an
  erased person writes (threads, ratings, memories, interviews, files items, audit); a commit made
  straight on the store; the merge of a branch into `main`. On another branch the marker is read at
  the head of `main` (a marker that lands between that read and the commit is not seen).
- **The refusal** is `GraphError::is_person_erased()` / `erased_person()`, built by
  `GraphError::person_erased(id)`. It is a `GraphError::Store(StoreError::Backend(..))` with a fixed
  prefix, NOT a variant: `ko-worker/src/error.rs` lists `GraphError`'s variants exhaustively
  (`wraps!`), so a variant added here alone breaks that crate. When that list has `PersonErased`,
  make it a variant and keep the two functions. Do not retry it: it fails until the person is restored.
- **`erase_person` and the round bound.** With the marker, saves through `Tx` stop, so the rounds end
  (tests `a_person_who_never_stops_saving_no_longer_hits_the_round_bound`). The bound
  `ERASE_PERSON_ROUNDS` stays for what the marker does not guard (a raw store commit, a merge): test
  `a_source_that_bypasses_the_check_still_gets_the_bounded_error`.
- **Restore.** `Graph::restore_person(system_ctx, person, now)` deletes the marker in one commit
  (`false` when there was none). It brings nothing back: sources, claims and blanked text stay gone.
  Nothing calls it from the API; SCIM re-provisioning does not restore (a person erased and then
  re-created keeps the marker, because the Person id stays). `Graph::is_person_erased(system_ctx,
  person)` reads it at the head of `main`.
- Tests: `tests/person_erased.rs` (marker commit before the first erase, refusal for every ctx, the
  stale-head interleaving, branches, tombstones, restore, who may mark) and `tests/erasure_gaps.rs`
  (a save racing each erase commit through the text-search seam is refused).

## Standing and restore (spec 0196)

- `Graph::person_standing(system_ctx, person) -> PersonStanding { erased, credentials_not_before }`: one
  `get_node` of the marker id on `main`. `restore_person` now writes a `PersonRestored` node (same id, `restored_at_ms`,
  label `internal`) instead of deleting the marker, so "restored at T" is durable. A later erase writes the marker over
  it. `Tx` checks only `PersonErased`. `is_person_erased` is unchanged.

## Ledger messages (spec 0218)

- No commit message carries a person's name (commit metadata is never purged): `add_person` writes `add person <id>`.
  Readers that show messages (`GET /v1/ledger`, `GET /v1/audit`) pass them through `ledger_message`, which shows an old
  `add person <name>` as `add person`.
- `View::all_still_readable(ids)`: every id readable and no erased claim among them; the test for showing text built
  from several nodes.
