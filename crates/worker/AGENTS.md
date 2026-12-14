# ko-worker

Background job runner.

Read the root `AGENTS.md` first. The spec for this crate is in `docs/specs/` (see `docs/LEDGER.md`
for which one). Invariants and commands specific to this crate are added below by the agent that
implements it.

## Commands

    cargo test -p ko-worker
    cargo clippy -p ko-worker --all-targets -- -D warnings

## Invariants

- `Runtime` owns the process-wide handles (store, registry, meter, authorizer, model source,
  queue); `TenantRuntime` is rebuilt per call and holds one `Graph` shared by all its engines.
  Never cache a `TenantRuntime` across a status change: `Runtime::tenant` is the active gate.
- `ModelSet::chat` in a `TenantRuntime` is always wrapped in `MeteredChat` for that tenant, and
  `Runtime::tenant` runs `ModelSet::validate(tenant.regulated)`. Build engines only from
  `TenantRuntime.models`, never from the raw `ModelSource` set.
- `provision` registers as `Provisioning`, bootstraps as the system actor, then sets `Active`;
  a bootstrap failure leaves the tenant `Provisioning`.
- Job handlers run with the tenant's system ctx and must be idempotent (queue retries them).
  Usage is metered only after a handler's engine call succeeds, so a retry never double counts.
- `MemoryQueue`: `QueuedJob.attempts` counts failures; the third failure dead-letters. A leased
  job is neither in `pending()` nor returned by `next()` until `failed` requeues it.
- `complete_interview` queues and meters nothing when the session has no reply sources.
  `ask` meters `Questions` for every returned outcome, not for errors.
- `propose_ontology` checks `ManageOntology` through the graph's authorizer before any read
  or model call.
- Tests share `tests/common/mod.rs` (MockChat handler keyed on `Purpose`, scripted extraction
  queue, fixed token usage of 10 in / 5 out per call).

## Connectors and skills (spec 0026)

- `RuntimeParts` gained `connectors` (`ConnectorSource`: `NoConnectors`, `FixedConnectors`),
  `actions` (`ActionRegistry`) and `allowed_actions`. `Runtime::with_regulated_actions` sets the
  extra list regulated tenants need (default empty, so a regulated tenant runs no outbound
  action). `Runtime::in_memory_with(models, connectors, actions)` for dev and tests.
- `TenantRuntime` holds `sync`, `skills` and the tenant's `connectors`. `SkillSettings` is built
  in `Runtime::tenant` from `Tenant.regulated` and those two sets. The skill engine gets its
  own `AnswerEngine` over the metered models.
- Jobs: `Sync` (one `sync_connector`, queues `Ingest` with `Cause::Connector`, requeues itself
  until the report is `done`), `RunSkill` (`NotInAudience`/`Disabled` complete the job, other
  errors retry), `Tick` (enqueues `RunSkill` from `SkillEngine::due` with
  `TriggerEvent::Schedule { fired_at: now }`, and a `Sync` per connector).
- A failed sync still queues `Ingest` for sources of connector commits made during the failed
  run (read from the commits' `derived_from`), because a retry resumes after the committed
  pages and would never report them again.
- Graph events: after `Ingest` and `Settle` the worker walks `main` back to the head it saw
  before the handler and calls `triggered_by` for each new commit; `resolve_conflict` does so
  for its own commit. Skill-caused commits are skipped (also guaranteed by `ko-skills`).
- `Runtime::last_sync(tenant, connector)` is an in-memory `SyncSummary` of the last `Sync`
  job (counts, `done`, `failed`; never a cursor, secret or error text). It does not survive a
  restart.
- Tests: `tests/common` has `env_with(Setup)`, `PagedConnector`, `Recorder` (an `Action`) and
  `Env::runtime(Setup)` for a second runtime over the same store (different action lists).

## Chat (spec 0033)

- `TenantRuntime.chat` is a `ChatEngine` over the metered models. `chat_ask` meters `Questions`
  and queues `Remember { turn }`; `save_capture` queues `Ingest` (`Cause::Human`) for the
  returned source; `correct` queues `Detect { claims }` for the returned claim only (not an
  ingest of the correction's source: the claim is already structured).
- Jobs: `Remember` (`ChatEngine::remember` as system; a turn or thread deleted meanwhile
  completes the job), `Detect` (conflict detection for given claims, then settle).
- `Settle` and `Detect` settle in the worker (`worker.rs::settle_commits`: beliefs, then packs)
  and build stale packs ordered by `popular_subjects` (Node packs of the most asked subjects
  first). `Ingest` still goes through `Pipeline::ingest`, which refreshes packs itself in
  `stale_after` order: ko-interview is outside this crate's lane.
- `Tick` also rebuilds the Node packs of the top 20 subjects whose packs are over 24 hours
  old. `PackBuilder::build` is a no-op when the claims and watched nodes are unchanged, so
  this only does work when something drifted.

## Tenant-chosen model providers (spec 0038)

- `TenantModels` is a `ModelSource`: no setting for the tenant -> the default source (so an
  environment-configured server behaves as before); a setting -> `build_tenant_models` with the
  tenant's `chat_api_key` from the `SecretStore`. The built set is cached per tenant and rebuilt
  when the setting, the key or `Tenant.regulated` differs from the cached one. Build it with
  `Runtime::in_memory_with_tenant_models` or put it in `RuntimeParts.models`; `Runtime::tenant_models()`
  exposes it (via the `ModelSource::tenant_models` default method, so `RuntimeParts` is unchanged).
- `save` validates (regulated mode, URL as written, key present when needed) before storing
  anything; an omitted key keeps the stored one. `clear` removes the setting and the key.
- `test_connection` makes one structured call with an unsaved candidate, stores nothing, and is
  limited to one call per `TEST_INTERVAL` (5 s) per tenant (`with_clock` for tests; a refused
  configuration does not use the slot). Provider failures become `ProviderErrorKind`, never a body.

## Runtime wiring (spec 0041)

- `RuntimeParts.vault`: every graph the runtime builds is `with_vault` (sealed sources, working
  erasure); `Runtime::in_memory*` use `Vault::in_memory()`. `VaultSecrets` is a `SecretStore` over
  `Vault::{put,get,delete,has}_secret`; errors carry the vault's fixed messages only.
- `RuntimeParts.index = Some((index, embedder))`: `TenantRuntime::build` wraps the embedder in a
  metering wrapper (estimated input tokens, 4 chars per token) and uses it for the `Indexer`,
  `ConflictEngine::with_index`, and `models.embedder` (so questions and claims share one vector
  space; it falls back to the tenant's own embedder if the index embedder fails). Every
  `AnswerEngine` gets `with_index`. `index_since(before)` applies the commits of `main` after
  `before`; it logs and swallows failures. Called after Ingest (even a failed one), Settle, Detect,
  `resolve_conflict`, `correct` and erasure. `Job::Reindex` is the only index failure that fails a job.
  The runtime passes the index to `Pipeline::with_index`, so conflict checks inside an ingest use
  it too. Settle first closes conflicts left with fewer than two living sides (`close_withdrawn`).
- `JobQueue::enqueue` is fallible (`QueueError`, `RuntimeError::Queue`); the API maps it to 503.
  `JobQueue::unfinished()` (default: none) lists queued and leased jobs for repair. The Postgres
  queue lists them too (spec 0070: `PgQueue::unfinished`, through `ko-api`'s `PgJobQueue`), so a
  purge or an ingest another process already queued is seen; only a queue that cannot list falls
  back to the default.
- Erasure: `TenantRuntime::erase_source/erase_person` call the graph, index the retraction, then
  queue `Settle` per erasure commit. The erasure commit on `main` is the ledger entry (actor and
  source id in the message, never text).
- Crash repair: a successful Ingest writes an `IngestMarker` node per source (internal label, no
  string props so it is never indexed). `TenantRuntime::repair` queues `Ingest` (cause
  `System { job: "repair" }`) for sources that are not shredded, have no claim, no marker and no
  unfinished ingest job. It runs on a tenant's first `Runtime::tenant` after start and as
  `Job::Repair`; a source it queued is not queued again by the same process.

## Uploaded files (spec 0051/0052)

- `TenantRuntime::files()` is the tenant's `ko_files::Files` (`RuntimeError::NoVault` when the runtime
  has no vault). Everything below is a thin wrapper that adds queueing and settling around it.
- `upload_file` stores the bytes (`Files::upload`), meters them and queues `Job::ExtractFile`, also
  for a duplicate that was never extracted. `Job::ExtractFile` reads the text, and ingests it
  when the item is the company's, a team's, or was uploaded straight into an interview; a personal
  file is read but its text stays out of the graph's shared claims until it is shared.
- `share_file` widens who sees an item (never narrows), settles beliefs and packs for the commit,
  and queues ingest of its text when it just became the company's or a team's.
- `relabel_file` replaces labels (adding is the uploader's; removing needs clearance) and settles.
  Adding a label the uploader lacks clearance for hides the item from them too.
- `erase_file` destroys bytes, text and the claims drawn only from the file, queues `Settle` per
  commit and drops the retracted claims from the index. The commit message holds ids, never text.
- `chat_ask_with_files(ctx, thread, message, attach, sink, now)` attaches `attach` to the thread and
  the stored turn first (the asker must read each; otherwise a not-found error before any model
  call), then asks with the thread's files the asker may read. The text is quoted material for the
  answer, never evidence in the graph. `complete_interview` ingests the files attached to the
  interview with the session.
- Audit entries and metrics hold ids, sizes and counts only. `Metric::TranscriptionSeconds` meters
  speech-to-text (spec 0052).
- Interview work (spec 0062, ADR 0013): `Job::InterviewWork` carries ids only. State is derived from
  the transcript plus the interview's `work` prop, so jobs are idempotent; `InterviewBoard` holds
  the per-interview lock and the wake counter for `?wait`. Spec 0073: the job holds no
  prompt text; the request calls `Sessions::store_reply` and the job `Sessions::next_message`
  (prompt, model call and pinned write live in `ko-interview`). Test: `the_worker_request_is_unchanged_by_the_move_into_ko_interview`.

## Purging erased history (spec 0066, ADR 0014)

- `Job::PurgeErased { tenant }`: queued by the `Settle` handler when the settled commit is an
  erasure commit (`ko_graph::erased_source_of(message)`), so it runs after the settle. Handler =
  `TenantRuntime::purge_erased(now)`: `plan_purge`; `Indexer::forget` of the plan's redacted claims
  and removed entities (a failure here retries with nothing written); `apply_purge`. A store that
  cannot purge leaves the erasures pending: the job logs one fixed line (no text) and completes,
  since a retry cannot help; `Graph::purge_state` shows `Pending`. Nothing re-queues it later
  (a later erasure's job covers older pending ones).
- Idempotent: nothing pending, nothing written. Erasure by `erase_file` has its own commit message
  and is not purged by this job.

## Purge follow-through (spec 0068)

- The `Settle` handler queues `PurgeErased` for any erasure commit (`Graph::is_erasure_commit`).
  `settle_erasures_since` settles erasures a sync made. `Tick` calls `TenantRuntime::purge_tick(now)`:
  a pending erasure older than an hour and no unfinished `PurgeErased` queues one; a store answering
  `Unsupported` is not retried and is logged at warn once per tick (tenant id, no text).
- `Runtime::with_erasure_purge_days` (1..=365, default 30); `TenantRuntime::erasure_entries` and
  `purge_info` feed the API (`pending`, `done`, `overdue`; `reason` when the store cannot purge).

## Credential scope per source (spec 0071)

- `ModelSource::limit_scope(&Tenant)` (default: empty, the platform's shared credential) names whose
  rate limit the tenant's model set uses; `Runtime::tenant` passes it to `ResilientChat::with_limit_scope`.
  `TenantModels` returns `tenant:<id>` for a tenant with its own provider settings, otherwise its
  default source's scope. A source that hands a tenant its own key must override it; never a key or
  anything derived from one. Test: `tests/model_scope.rs`.

## Jobs stay with the process that holds the graph (spec 0075)

- `Runtime::served_tenants()`: registered tenants whose graph the store can resolve (`main` found).
  Any error leaves a tenant out. `Worker::run_once` leases with `JobQueue::next_for(&served)`, so a
  job of another tenant is neither run nor failed nor counted. `next_for` defaults to `next`
  (a queue only one process reads); `MemoryQueue` and `ko_api::SharedJobQueue` filter. A new
  `JobQueue` for a shared backend must override `next_for` and `waiting_outside`.
- `Worker::drain(now)` = run to idle, then warn once per (tenant, `Job::kind()`) for jobs left
  to others (`Drain.left`). The server calls it on `KO_JOB_POLL_SECS` (`ko_api::spawn_drain`).
- Status is not part of serving: a suspended tenant whose graph is here still has its jobs run
  here and fail on the active gate (as before). A job for a tenant missing from the registry waits
  forever (nobody serves it); before this spec it failed and dead-lettered. Tests: `tests/served.rs`.

## Blocked purges (spec 0082)

`PurgeInfo.blocked` carries `ko_store::PurgeBlock` while the store refuses to purge on its
storage (`Store::purge_blocked`); `purge_tick` returns `PurgeTick::Blocked` after one probe and
one warn line per tick and queues nothing. Listing and `purge_info` never take a tenant lock.
Known gap: `TenantRuntime::purge_erased` (`tenant.rs`) does not check `purge_block` itself; it
relies on the store answering the refused purge with `Unsupported`.

## The purge job asks first (spec 0085)

`TenantRuntime::purge_erased` calls `purge_block()` after finding something to purge and before
`Indexer::forget`: when the store refuses on this storage it logs one fixed line, returns an empty
`PurgeReport` and the job completes (no forget, no `purge_history` call, no failure or retry). The
erasures stay pending and the tick keeps answering `Blocked`. Test: `a_blocked_purge_job_touches_nothing`.

## Writes survive concurrent writers (spec 0093)

- Lanes: `Worker::run_once` runs at most one job of a tenant at a time in a process (a
  `tokio::sync::Mutex` per tenant in `Runtime`, `runtime.rs::Lanes`), however many drains run;
  jobs of different tenants run in parallel. It leases with `next_for(tenants whose lane is
  free)`, so a busy tenant's backlog never holds up another tenant, and a drain that finds
  every served tenant busy returns at once: the drain that holds the lane looks again when its
  job ends, so no job is stranded. A queue that ignores the tenant filter (the default
  `next_for`) may hand out a job of a busy tenant; it then waits for the lane while leased.
  Consequence: `run_until_idle` returns when no job is *ready for this drain*, not when other
  drains have finished theirs. Wait for those drains (join the requests), not for the queue.
- Head moved is not a job failure. `run_in_lane` runs the job again at once against the new
  head (after a `yield_now`), inside the lane; the queue is never told, so `attempts` does not
  move. Bound: `JobRetry::head_moved_retries` (default 100) consecutive losses of one job in
  this process, then it is an ordinary failure. Reason: every loss means another commit
  landed, so the system progressed; 100 losses in a row means the job is stuck for another
  reason or moves the head itself, and the attempts rule then makes it visible. Detection is
  `RuntimeError::is_head_moved` (structural, through every engine's error). Handlers must stay
  idempotent: they are run again from the start.
- Other errors go back to the queue (`failed`), after a wait that doubles (250 ms, 500 ms,
  cap 8 s; `JobRetry`), taken from `JobRetry::sleeper` (tests inject one that records and
  does not sleep). The job stays leased while it waits. No wait before the dead-letter.
  `Runtime::with_job_retry` sets it; the default really sleeps.
- A dead-lettered job is logged at error: tenant, job kind, id, failure count, no content
  ("job dead-lettered"). The count is `queue.dead().len()`; there is no admin or metrics
  surface for it yet.
- Direct writes in a request (`TenantRuntime::save_capture`, `correct`) are run again up to
  20 rounds (each after a yield, on top of the chat engine's 5 tries) while they fail only
  because the head moved; then the head-moved error is returned (409), never success.
- Tests: `tests/concurrency.rs` (a `Spy` store moves the head, rendezvous and overlap counts).

## Lost races and dropped runners (spec 0105)

- `RuntimeError::is_head_moved` walks every engine error by an exhaustive `match` per type
  (`error.rs`, the `wraps!` macro): each variant is "wrapping" (one inner error) or "terminal".
  A variant added to any engine error does not compile there until it is sorted, so the walk
  cannot fall behind (`Error::source` cannot be used: `#[error(transparent)]` skips the wrapped
  error). A new engine error type that can carry a `StoreError` needs a `wraps!` line and a
  `ladder!` entry. Test: `tests/head_moved.rs` (one case per wrapping path).
- Interview work: a lost head race inside `work_interview` is never recorded as a `failed` flag
  and never returned as `Ok`. It is returned as `Err`, so `run_in_lane` runs the job again, and
  past its bound the queue retries and dead-letters it. The worker then writes the fixed
  `failed` flag on the interview (`record_interview_work_dead`, best effort) so the person sees
  `Failed` and can retry. Other errors (model, ...) still become the `failed` flag with `Ok`.
- `mark_ingested` writes the marker again (up to 50 times) when it loses a head race. A lost
  marker made an interview owe, and then ingest again, sources it had already ingested.
- `MemoryQueue` and drops: `Worker::run_once` holds a `Lease` from the moment it leases a job.
  If the future is dropped before `done` or `failed`, `JobQueue::abandon(id)` (new, sync,
  default no-op) puts the job back at the front with `attempts` unchanged. `done` and
  `failed` are unchanged. A queue that leases in a database (`ko_api` `PgJobQueue`,
  `crates/control-pg`) must implement `abandon` (release the lease row; it cannot await in
  `Drop`, so spawn the update or clear the lease column in a statement run from a spawned
  task) or its leases only expire on their timeout.
- Tests: `tests/interview_races.rs` (8 interviews x 10 replies, multi-thread, every
  acknowledged reply ingested, nothing dead), `tests/concurrency.rs` (dropped runner, interview
  work that loses and never wins).

## Background lane, one graph handle, coalesced ingest (spec 0110, ADR 0016)

- Lane: `run_in_lane` runs every job inside `ko_models::background(..)`, so all its model calls
  (extraction, conflict checks, pack summaries, however deep) are granted in the background lane
  (spec 0108). The marker does not cross `tokio::spawn`: a handler that spawns must wrap inside.
  Test: `tests/shared_graph.rs` (records `current_lane()` in the mock model).
- Graph handle: `Runtime` holds one `ko_graph::ScopeCache`; `Runtime::graph()` builds every `Graph`
  with it, so the scope table of a commit is loaded once for all jobs and requests of this
  runtime's store (before: a cold cache per call, 50 loads for 50 jobs; now at most 1). One cache
  per store: never share it between runtimes over different stores. `purge_erased` calls
  `ko_ontology::forget_cached` before and after `apply_purge` (`ko_ontology` now exports
  `forget_cached` and `CACHE_CAPACITY`).
- Queue contract (additive, default: none):
  `async fn take_waiting(&self, tenant: TenantId, max: usize, pick: &(dyn for<'j> Fn(&'j Job) -> bool + Send + Sync)) -> Vec<QueuedJob>`
  leases up to `max` further waiting jobs of `tenant` for which `pick` is true, oldest first. The
  `for<'j>` is the spec's signature spelled out: `async_trait` otherwise pins the argument's
  lifetime and the trait cannot be implemented. A returned job is a lease like one from `next`
  (`done`, `failed`, `abandon`). A queue that does not implement it keeps today's behaviour.
  `ko_api`'s wrappers and `crates/control-pg` (spec 0111) must implement it for the shared queue:
  select the tenant's `queued` rows with the same filter as `next_for`, in id order, apply `pick`
  in Rust, mark at most `max` as leased in the same statement (`FOR UPDATE SKIP LOCKED`), and
  return them. `pick` must be called at most once per candidate and without awaiting.
- Coalescing (`Worker::run_once`, `join_waiting`): an `Ingest` job with `attempts == 0` takes the
  waiting `Ingest` jobs of its tenant with an equal `cause`, up to `MAX_COALESCED_SOURCES` = 20
  sources in all. **Off by default** (`Runtime::with_ingest_coalescing`, default 1;
  `Worker::with_max_coalesced(n)` overrides it): existing tests (`concurrency.rs`, `ko-api`)
  script one extraction reply per job and count jobs, so a default of 20 would change them. The
  server must call `Runtime::with_ingest_coalescing(MAX_COALESCED_SOURCES)` where it builds its
  runtime (`crates/api`, outside spec 0110's lane) for the feature to run in production. Taking happens after the tenant's lane is
  held. A taken job that has failed before (`attempts > 0`) or would pass the limit is given back
  with `abandon` (youngest first, so the queue order is kept). The group's sources are ingested as
  one `Ingest` (each source once, queue order) by the same `run_in_lane`, so a lost head race is
  still run again at once and the head-moved bound applies to the group.
- Limit, why 20: extraction already packs short sources into one request of about 1,800
  characters, so 20 one-line saves are one extraction request and one set of commits instead of 20.
  A bigger group saves little more, costs more when it fails and holds the tenant's lane longer.
- Failure rule: when the combined ingest fails (not a head race), nothing is failed on its
  account. Each job is run alone in queue order (inside the same lane hold): a success is `done`
  at once; a failure goes through the ordinary rule after the lane is released (wait, `failed`,
  third failure dead-letters). So one bad source never dead-letters the others, and the group's
  failure never counts as an attempt. A job that has failed once is never coalesced again, so a
  bad source costs a group at most one failed combined attempt. Cost of the rule: a failure that
  is not about a source (the model is down) makes N+1 attempts instead of 1 on its first round.
  Dropping the runner (any await) gives every held job back (`Group::drop`, `abandon`), attempts
  unchanged, oldest first.
- Privacy: coalesced sources of different people share one extraction request to the tenant's own
  model; claims, entities and labels still follow the scopes of the source each claim names (the
  extractor's existing multi-source rules, also used by interview completion and connector sync).
  Only equal `cause` is required; nothing about the author or scope is compared.
- Measured, one steady-state saved fact ingested alone (mock model, counting store; `Cause::Human`,
  one claim about an existing entity; tests: `tests/coalesce.rs`):

  | step (crate) | commits | model calls |
  |---|---|---|
  | extract (ko-interview) | 1 | 1 Extraction |
  | conflict check (ko-conflict) | 0 | 1 ConflictCheck (per claim against its candidates) |
  | recompute beliefs (ko-belief) | 1 | 0 |
  | build packs (ko-packs, `build pack` x6) | 6 | 6 Summary |
  | ingest marker (this crate, `mark_ingested`) | 1 | 0 |
  | total | 9 | 8 |

  The first fact of a tenant is 9 commits and 7 calls (no candidates, no conflict check).
  40 saves: before 354 commits (40 jobs; 234 pack builds, 40 each of extract, recompute, mark) and
  314 model calls (40 extraction, 40 conflict check, 234 summary); coalesced 18 commits (2 jobs;
  12 pack builds, 2 each of the others) and 54 model calls (2 extraction, 40 conflict check, 12
  summary): 19.7 times fewer commits, 5.8 times fewer calls.
- What remains per job, and who would have to change: 1 commit per extraction window (`ko-interview`),
  1 `recompute` (`ko-belief`) and one `build pack` commit per stale pack (`ko-packs`: `refresh_many`
  builds the summaries together but commits each pack alone; one commit for all packs would take 6
  to 1), and one ConflictCheck call per claim (`ko-conflict`). This crate's own commit is the
  ingest marker, 1 per job; it cannot join an engine commit because it is written after the
  pipeline's last one and an interview relies on it, so only coalescing reduces it.

## Coalescing across scopes, heartbeat (spec 0111)

- Privacy: `Worker::join_waiting` groups an `Ingest` job with the leader's only when both have
  equal `cause` **and equal `Visibility`**: the set of scope ids and the label set on the
  source's node, read from `main` with `store.get_node` (`worker.rs::visibility_of`, no content
  opened). A scope id fixes the scope's kind and owner (tenant, team, person profile/private,
  thread people), so equal ids mean the same owner kind; the author is not compared. A job
  has a visibility only if every one of its sources has the same one. Not decided (the leader
  or the candidate has a source that is missing, not a `Source`, differs from its siblings, or
  any read or the tenant gate fails) means not coalesced: the leader runs alone, a candidate is
  given back with `abandon`. `pick` runs inside the queue and sees only the job, so the
  visibility check happens after `take_waiting`; mismatches are abandoned youngest first (order
  kept). Not proven: a source whose scopes or labels change (`relabel_file`, `share_file`)
  between the check and the extraction read; the extractor still gives each claim its own
  source's scopes and labels, so only the one shared request would be affected.
  Tests: `tests/coalesce.rs` (`saves_of_two_scopes_...`, `confidential_and_plain_...`,
  `people_who_share_...`, `a_job_whose_sources_differ_...`, `a_source_that_is_not_the_leaders_...`).
- `JobQueue::heartbeat(id)` (async, default no-op) and `JobQueue::heartbeat_every()` (default
  `None`). `Lease::new` spawns, for a queue that returns `Some(period)`, a task that calls
  `heartbeat` every `period` until `settle` or `Drop` aborts it; so a job that waits for its
  retry delay or for the lane keeps its lease. The first beat is one period after leasing.
  Test: `tests/heartbeat.rs` (a queue with a 1 ms period; `done` waits for three beats, no
  sleeping).
- `Runtime::with_queue(queue)` swaps the job queue of a runtime clone (jobs in the old queue stay).
- Servers: `ko_api::assemble` calls `with_ingest_coalescing(KO_INGEST_COALESCE, default
  MAX_COALESCED_SOURCES)`. The library default stays 1.

## Per-tenant queue question (spec 0136)

- `JobQueue::has_unfinished(tenant)` answers "does this tenant have a queued or leased job"
  without listing. Its default body goes through `unfinished()`, so every implementation and
  wrapper must override or forward it, or it silently keeps the cost of listing the whole
  queue. Save paths (`work_state` in `ko-api`) use it; do not put `unfinished()` on a request path.

## Text index (spec 0143, ADR 0017)

- `TextIndexing` (here because this crate sees both `ko-graph` and `ko-index`): implements `ko_graph::TextSearch`
  over `TextIndexer` + a `TextIndex`. `search` does `catch_up` (one `resolve` when current; the commits since the index's own, read from the log;
  a rebuild when empty) under a per-tenant lock, then searches without it. Failures are logged by tenant and error only.
- `Runtime::with_text_index(index)` turns it on for every graph the runtime builds (`Runtime::in_memory*`
  do, with an in-memory index). Without it the store's search is used.
- Erasure: `purge_erased` calls `TextIndex::purge` for `PurgePlan::text_nodes()` before `apply_purge` (an error
  retries the job), and afterwards for the nodes the purge rewrote (`report.nodes`, `report.scrubbed`), then
  `refresh`es them. A purge that reports incomplete, or a failure in the second step, clears the tenant's index
  (rebuilt by the next search). Not covered: a node that holds erased text but that neither the plan nor the purge report lists (the index forgets exactly what the purge identifies; anything the purge itself misses is missed here too).

## Index catch-up off the save path (spec 0146)

- `TextIndexing::committed` does no store read, no index write and takes no lock. It makes sure one background
  task is queued for the tenant (`Pending.queued`) and spawns it on the current tokio runtime (no runtime: nothing,
  the next search catches up). The task waits for the tenant's lock, clears `queued`, does nothing if the index has no
  recorded commit (first search builds it), else runs `catch_up`. Commits announced while one catch-up runs queue at most
  one more. `search` still catches up under the lock first, so it sees every commit that returned before it.
- `stats()` (`TextIndexStats { current, applied, rebuilt, nodes }`) counts every catch-up, search or background;
  debug log per catch-up (tenant, outcome, count), info for a rebuild. `settle()` waits for zero queued or running tasks.
- `Runtime::shutdown()` awaits `settle` (the runtime had no shutdown hook). The host must call it when it stops.
- Tests: `tests/text_catch_up.rs` (a `Gated` index holds writes on a `watch` channel; no sleeps). A test that wants the
  index at head right after a commit must `settle()` first.

## What a save's jobs read (spec 0150)

- `tests/save_reads.rs` runs one more save's jobs (`Ingest`, run to the end) on a tenant of 50 and one of 400 sources over a
  counting store: no whole-type listing of Claim, Conflict or Role, the same whole-type listings at both sizes, and the
  number of store calls within 20% (283 and 283 at the time of writing; 321 and 1,021 before). The listings that remain
  are named in the test (`NAMED`): Company (`ko_interview::ingest::TypeListings`), OntologyType and OntologyRelation
  (`ko_ontology::storage::load`), Scope (`ko_graph::graph::load_scopes`), Skill (`ko_skills` `triggered_by`). All are
  outside this crate.
- The conflict sweep (`ko-conflict`, run by `Pipeline::settle_commits`) reads the claims of every open conflict on every
  save, by property: about three calls per open conflict (`the_sweep_reads_per_open_conflict_by_property_and_lists_nothing`).
  It makes a save's cost grow with the tenant's open conflicts. Not fixable here.
- `refresh_popular` (the tick) reads the packs of each popular subject by target (`ko_packs::packs_of_target`), not
  every Pack.
- `Runtime::tenant` builds a new `TenantRuntime` (and with it a new `PackBuilder`) for every job; anything a builder keeps
  lasts one job unless the runtime hands it a shared handle (spec 0165, below). The profile memo in `ko-packs` is
  process-wide for that reason.
- `TenantRuntime::repair` lists every Source (`nodes_by_type Source`) and reads each one's marker and edges; it runs once
  per tenant per process start and on `Job::Repair`, not per save. Left in place.

## One job reads once (spec 0155)

- `Worker::run_in_lane` runs each attempt of a job inside `ko_store::job_reads::scope`, so a read the job repeats (the branch
  head, a node by id, a by-property read, edges) is sent to Postgres once. A rerun after `HeadMoved` is a new attempt and so a new,
  empty scope: it reads the head the winner left. A coalesced group runs as one job in one scope; when it fails and its jobs
  run one by one, each is its own scope. The scope ends with the attempt (success, error or a cancelled future).
- Scoped: only `Ingest` (a coalesced group), `Remember` and `Detect`, the kinds measured to repeat their reads (spike 0154).
  `uses_read_scope(&Job)` is the rule and it is an allowlist. No scope: `Settle` and `PurgeErased` (they must read what the
  store holds now), `Reindex` and `Repair` (each thing is read once), and every kind that may pick up another writer's commits
  while it runs (`InterviewWork`, `Sync`, `RunSkill`, `Tick`, `FindGaps`, `ExtractFile`): inside a scope a job reads the head it
  saw first. Add a kind only with a measurement and a look at what it reads while others write.
  Request paths (chat asks, answers, search) never are: the scope is entered only here. `Worker::with_read_scopes(false)`
  turns it off (a measurement switch, an incident lever).
- Left out: the tenant's model settings (read once per model call, 54 repeats a group in 0154) and the queue and control
  data. They are not graph reads addressed by a commit, so the store scope does not see them; they live in `ko-control`/
  `ko-vault`/`TenantRuntime` (outside this item's files). The by-claim read loops of `ko-packs`/`ko-conflict` still send
  distinct probes (0154 change 1); the scope only removes the exact repeats.
- A job's reads are a snapshot of the head it first saw, until its own commit or a lost race. A job that waits for another
  writer's data during its run (none does today) would not see it; reads at a commit never change.
- Test `tests/job_scope.rs` (offline): `Scoping`, a store over the env's `MemoryStore`, memoizes through `job_reads` the way
  `PgStore` does and counts the calls that reach the inner store (a statement on Postgres). An ingest group of 4 sources and a
  Remember job make fewer such calls with the scope than with `with_read_scopes(false)` (280 to 158 and 9 to 7 on a fresh
  tenant); `Settle`, `PurgeErased` run unscoped; a failed job puts nothing in a caller's scope; a job that loses a head race
  (another writer commits first) reruns in a new scope, reads the new head and succeeds. The worker crate has no Postgres
  dev-dependency; the same two jobs over `PgStore` through a counting relay (a temporary test) sent 323 and 217 statements
  (ingest group, off and on) and 16 and 14 (Remember) on a fresh tenant.

## Remember jobs of a tenant run together (spec 0162)

- `run_once`: a leader that is a `Remember` takes the other waiting `Remember` jobs of its tenant (`join_remember`,
  `JobQueue::take_waiting`, queue order) up to `MAX_REMEMBER_GROUP` (8, `Worker::with_max_remember_group`; 1 is the old
  one-job-at-a-time path). It runs in the tenant's lane like any job, so an `Ingest` (or any job) of that tenant does not start
  until the group has ended. Any job may join, whatever its attempts: one failing turn cannot spoil the others.
- Why 8: the model limiter's default places (`RetryPolicy::max_concurrency`); background alone may use all 8, so a group is
  one wave of calls. With asks waiting the background lane is guaranteed `max(1, 8/4) = 2` places: the rest of the group waits
  in the limiter's queue. There is no cap of our own; the limiter decides. More would run no sooner and hold the lane longer.
- `run_remember_group` calls `ChatEngine::remember_group` once, inside `ko_models::background` and one read scope (0155). The
  group's outcomes are per job: a thread or turn that is gone is done; any other error is that job's own and goes through
  `conclude` (the wait, `failed`: back in the queue with one more failure, dead-lettered at the third), after the lane is
  released. Nothing is failed on another job's account and nothing is rerun one by one. A tenant that cannot be built runs
  each job alone, so each meets the same error under the usual rules.
- A lost head race is not rerun at this level: `remember_group` plans its write again from a fresh read inside its own retry and
  repeats no model call (as `remember` never does). So `JobRetry::head_moved_retries` does not apply to a group.
- The cost: two turns of one person in a group run their calls one after the other (the later one is shown what the earlier
  left), so a group of one person is no faster than before. A group of different people takes about one call time.
- Tests `tests/remember_group.rs`: a gated model (the test opens it; a name of its own, so the shared limiter is its own) shows
  K calls in flight, the limiter's cap (3 of 8), the order of one person's turns, one failure (job back once, nothing dead), a
  head moved by another writer (no call repeated, the write starts from a fresh list), an ingest that waits for the group,
  and equality with `with_max_remember_group(1)`.

## The kept sets outlive a job (spec 0165)

- Why: 0156 (open conflicts, `ko-packs`) and 0161 (claims by subject, `ko-conflict`) keep ids per tenant "from job to job",
  but the engines were built per job (`Runtime::tenant`), so the sets lived and died with one job (spike 0163: 729
  `Claim` by `subject` reads a group, 24 of 24 `detect` runs attaching with nothing kept).
- `Runtime` owns one `KeptSets { conflicts: ConflictKept, packs: PackKept }` (created in `Runtime::new`, shared by clones,
  never by two `Runtime::new`; no static). `TenantRuntime::build` gives it to its `ConflictEngine::with_kept` and
  `PackBuilder::with_kept`. `Runtime::with_kept_sets(false)` turns it off (every engine keeps its own, as before: a
  measurement switch and an incident lever), `with_kept_tenants(n)` sets the cap, `kept_sets()` reads it.
- The ingest pipeline (`ko_interview::Pipeline`, outside this lane) builds its own `ConflictEngine` and `PackBuilder` with no
  way to hand them a handle, and a job's ingest, settle and sweep all run through it. So `Worker::run_in_lane` and the
  Remember group run inside `ConflictKept::scope` and `PackKept::scope` (`Runtime::with_kept_scope`): an engine made
  without `with_kept` uses the scope's handle (a `tokio::task_local!`, like `ko_models::background`; it does not cross
  `tokio::spawn`). The scope belongs to a `Runtime`, so two runtimes still share nothing. The clean fix is
  `Pipeline::with_kept(..)` in `ko-interview`; the scope then becomes redundant for it.
- Cap: `KeptSets::DEFAULT_MAX_TENANTS` = 32 tenants in each set, least recently used dropped (on give-back); on top of the
  per-tenant caps of 0156/0161. A tenant being used by a run is not in the set, so the cap bounds the idle ones.
- The purge: `TenantRuntime::purge_erased` drops the tenant's part of both sets before and after `apply_purge`
  (`self.packs.forget_tenant`, `self.conflicts.forget_tenant`, which now reach the shared handles). A run that took a
  set before the purge does not give it back (epoch per tenant, see the crates). Other history rewrites or tenant
  removals in the worker: none. `apply_purge` is the only one; `erase_source`, `erase_person` and `erase_file` retract
  claims in ordinary commits, which the log shows to the sets. Nothing removes a tenant.
- Concurrency (jobs of one tenant are serial, requests and `Tick` are not): a set is taken out by one user and given back;
  another user of the tenant meanwhile finds none and reads as before (never waits, no lock across an await).
- Reads in the test (`tests/kept_sets.rs`; Acme linked to 40 companies, 6 sources a group, one worker, mock model):
  `Claim` by `subject` 53 / 63 / 69 and `Conflict` by `status` 4 / 4 / 4 for groups 1, 2, 3 before (sets off); 53 / 11 /
  11 and 4 / 0 / 0 after. The 11 are the hub (conflict detection, the new claims' subject), the subjects of the 3 open
  conflicts (the sweep), one extractor read and six pack reads; none is a linked node (40 of 40 peers read before, 3
  after, the 3 being the open conflicts').
- Spec 0165 went one step past 0161 for the open conflicts of `ko-conflict`: the sweep read them by status in every run
  (two reads), which the carried set of 0161 did not cover; `Kept` now also keeps the ids of the open and in-review
  conflicts (read once by status, then advanced from the log) so a later run reads them with one `get_nodes`.
- Behaviour 7 (state documented as lasting "for the builder / the engine"), reported, not changed: see the report of 0165.
  `ko-conflict` `Retries` (sweep.rs, the unusable-reply counters of 0063) and `ko-packs` `KEPT_PROFILES` (process-wide
  static, 0150).

## Packs on a delay (spec 0164, ADR 0018)

- `Runtime::with_pack_refresh_delay(d)`, default zero (as before: packs are rebuilt inside the save's job). Above zero
  the tenant's `Pipeline` is built `without_pack_refresh()` and `run_ingest` first calls `schedule_pack_refresh`, which
  uses `JobQueue::enqueue_once` to make one `Job::PackRefresh { tenant, after, due }` per tenant, due (first uncovered
  save + delay). A later save does not move `due` and does not add a job. It is scheduled before the ingest writes
  anything, so a crash or failure after the save cannot lose the fact that packs are behind.
- Where "covered up to" lives: in the waiting job itself (`after` is the head before the first uncovered save). Nothing
  else is stored; the Postgres queue keeps the job (and its `not_before`) across restarts. The memory queue loses it at
  exit, as it loses every job.
- `Job::not_before()` is the time a job may not run before; `MemoryQueue` and `PgQueue` skip such a job without letting
  it hold up the jobs behind it. The worker leases with its own `now` (`next_for_at`), so tests drive time.
- `run_pack_refresh` reads the commits since `after` (`REFRESH_SCANS`), and rebuilds what is stale in one
  `refresh_many_report` commit. A pack the model gave no summary for stays and the job fails with `PacksNotBuilt`;
  the third failure queues a successor with the same `after`, so the due fact is never dropped.
- Back-off (lead review of 0164): `Job::PackRefresh.generation` (serde default 0). When the failure is `PacksNotBuilt`
  the successor is generation + 1, due `now + max(delay, 30 s) * 2^generation`, at most 1 h. After generation 5
  (`MAX_REFRESH_GENERATION`) has used its attempts there is no successor: an error log with the tenant and the packs
  left stale, and the job dead-letters. Any other failure (store, queue) queues a successor of the same generation due
  one delay on, forever: infrastructure trouble never loses the fact that packs are due. A successor has the kind word
  `pack_refresh_retry`, so a save's `enqueue_once` (kind `pack_refresh`) never finds it waiting: a save during a
  back-off gets its own generation 0 refresh due by its own time, and the retry is neither pulled forward nor reset.
  Bad pack bound: 6 generations x 3 attempts x 2 model calls = 36 calls, then nothing until a later save or tick.
- Erasure and retraction (`Settle`, `Detect`) are untouched and rebuild at once at any delay. `PackRefresh` is not in
  `uses_read_scope`: it must see commits made since it was queued.
- `work_state` and `finish_jobs` ignore a job still held (`has_unfinished_due`), else a save would read as "accepted"
  for the whole delay and shutdown would wait on it.
- Known: a model-skipped pack retries forever through successors; a queue that cannot look (default `enqueue_once`)
  may hold a duplicate refresh (costing a no-op job, never a lost one). Tests: `tests/pack_delay.rs`.

## A due refresh goes first (spec 0168)

- `JobQueue::next_for_at` (and `next`, `next_for`) lease, for the tenant of the oldest leasable job, a queued
  `PackRefresh` (either kind) whose `not_before` has passed instead, so a pack is as late as the delay plus one run, not
  as late as the backlog. Nothing is migrated: the job and its row are the same, only the pick changes.
- The walk from the oldest job stops at the first erasure job of that tenant (`Job::is_erasure`: `Settle`,
  `PurgeErased`), the oldest job itself included: a refresh never passes an erasure job queued before it, so erasure
  jobs keep their order against each other and against every job and are never delayed by a refresh. A refresh queued
  after a `Settle` runs after it; the `PurgeErased` the settle queues is behind the refresh and the refresh goes first
  (the erasure commit and the settle's rebuild came before it). Other tenants' jobs are never passed over.
- A refresh is not coalesced (`take_waiting` skips jobs with a time), so ingest and remember groups are unchanged.
- At most one refresh a delay period runs per tenant: the next is queued by the first save after this one's lane, with
  `due` a delay later (`tests/pack_first.rs` prints the share: 3 of 93 steps for 90 saves at 30 s).
- The Postgres queue does the same in SQL (`crates/control-pg/AGENTS.md`); `ko_control_pg::PROMOTED_KINDS` and
  `ERASURE_PAYLOAD_KEYS` must equal `Job::kind` and the serde key of the erasure jobs (`ko-api` test pins them). Add a
  job to `Job::is_erasure` and to that list together.
- The pack summaries of a refresh already run concurrently (`PackBuilder::refresh_keys` -> `summarise_all`, 8 in flight,
  one commit); nothing changed there.

## A refresh that finishes while saves keep arriving; time inside a pass (spec 0170)

- The pack refresh no longer starts over under live writers (see `crates/packs/AGENTS.md`, spec 0170): saves landing while
  it runs cost re-pins, not summaries. `run_in_lane` does not run a `PackRefresh` again on `HeadMoved`: the builder has
  already tried its bounded passes, so the job fails once per lease and the queue's back-off retries it (same generation,
  due one delay later once dead-lettered). Other jobs keep `JobRetry::head_moved_retries`.
- The one-`now` reading of spike 0169 was right: `run_until_idle(now)` leased every job of a pass at `now`, and the jobs of
  the pass stamped their refresh `now + delay`, so a refresh queued during a pass was never due in it.
  `Worker::with_pass_clock(clock)` (`PassClock`, `monotonic_clock()`) leases and runs each job at `now` plus the clock's
  time since the pass began. Off by default (a worker without a clock behaves as before; tests that fix the time rely on
  it); the server's three drains (`ko_api::serve`) turn it on with `monotonic_clock()`. The inline drains of
  `routes.rs`/`config.rs` (`worker_inline`, tests and development) do not. A test passes a clock that steps per read.
- Tests: `tests/pack_delay.rs` (`raced_world` over `CountingStore::racers`, `stepping_clock`).

## An ingest job that does not redo its work when a save lands (spec 0172)

- No change in `src/`. The work is in `ko-interview` (`Extractor::extract_batch`, `Pipeline::settle_commits`) and `ko-conflict`
  (`detect`, `repin`): a lost head race at the job's own commit (extraction, conflict detection, belief scoring) is written
  again on the new head, without a model call, when every commit in between only added a new Source or touched a
  `CaptureProposal`, `Thread` or `Turn` (the API's save of a capture). Spike 0171 (section 7): the saves are the only
  commits that moved the head under an ingest job; the lane is serial. See `crates/interview/AGENTS.md` for what a result
  depends on and how each is checked.
- `run_in_lane` is the fallback and its bound is unchanged (`JobRetry::head_moved_retries`, 100): it still runs the job again
  from nothing on `HeadMoved`. It now gets one when a commit in between changed something the job read (a claim on a subject
  of the group, a retraction, an erased source, an entity, the ontology), when a commit was written again `MAX_REPINS` (32)
  times and the head moved again, or when the log cannot say (a merge, a gap over 2,048 commits). Under saves alone it gets
  none: with 1, 6 and 25 real saves (`TenantRuntime::save_capture`) landing before the extraction commit the job is leased
  once, run once, asks the model as often as with no saves and writes the same claims, conflicts and beliefs.
- Read scope (spec 0155): nothing needed. A commit attempt that returns, lost or not, drops the scope's remembered head
  (`head_guard`), the re-pin resolves the head again after the failed attempt, and every other read of a job is keyed by commit,
  so the later steps (detection, scoring) read the head the re-pinned commit left. Test: `tests/job_scope.rs`
  (`a_commit_written_again_after_a_save_keeps_the_scope_on_the_new_head`, over the scope-memoizing `Scoping` store).
- Tests: `tests/ingest_survives_saves.rs` (real saves through `save_capture` racing the extraction commit; a claim on Acme
  makes the worker run the job again once; writers that never stop end the lease after the worker's bound with nothing
  partial and the job back in the queue with one attempt; more saves than `MAX_REPINS` fall to one worker rerun).
  `CountingStore::ingest_racers` runs a writer before each commit of an ingest job (`extract knowledge`, `detect conflicts`,
  `recompute claim beliefs`) and `ingest_attempts` lists the attempts.

## Chat load does not rerun an ingest job (spec 0176)

- No change in `src/`. The mixed load of spike 0174 reran ingest because a thread summary (`ThreadSummary`) and a new thread
  (`Scope`) were not on the re-pin list; both are now (a scope only when no source of the job is in it, and only a `People` scope),
  with `TopicStats`. The chat commits that remain not harmless: a person's first private scope, sharing a thread, deleting it,
  memories, an erasure, and the `Question` the answer step queues for a question it cannot answer (a chat question with no answer
  during an ingest job still costs a worker rerun; ingest compares open questions by text). Full table: `crates/conflict/AGENTS.md`.
- A conflict-check group is one wave up to `MAX_CONCURRENT_CHECKS` (32) and the model limiter: `KO_MODEL_MAX_CONCURRENCY` (default 8,
  at most 32) decides how many of a group's checks reach the provider at once.
- Test: `tests/ingest_survives_saves.rs::a_chat_exchange_landing_during_an_ingest_job_costs_it_commits_and_nothing_else` (the real
  `create_thread` and `chat_ask`, including a thread summary written and rewritten, 1, 6 and 25 times before the extraction commit:
  one lease, one run, the same model calls and result as a quiet run).

## A pack refresh runs beside the lane (spec 0180, ADR 0019)

- A `PackRefresh` does not take the tenant's lane. It takes the tenant's **refresh slot**
  (`Lanes::try_slot` / `Lanes::slot`), a second per-tenant mutex: at most one refresh of a
  tenant runs in this process, however many drains there are. The jobs that erase or purge
  (`Job::is_erasure`: `Settle`, `PurgeErased`) take the slot too, before the lane, so such a
  job and a refresh never run together. Lock order is slot, then lane; a refresh never waits
  for a lane. (`Sync` also erases connector-deleted items inside its own run; it is not on the
  list: spec 0168's rule for erasure jobs is unchanged, and its erasure commits are followed by
  a `Settle` that is.)
- The queue side, for other processes: `JobQueue::next_refresh_for_at` leases a due refresh
  whatever the lane is doing, `JobQueue::next_lane_for_at` leases the lane's jobs and never a
  refresh. Both have defaults (`None`; `next_for_at`), so a queue written before this spec
  works: its refreshes come through the ordinary lease and the worker runs each beside the lane
  under the slot. The old `next`, `next_for`, `next_for_at` are unchanged (first in first out,
  the promotion of spec 0168, no rules): tests lease several jobs without ending them.
  `MemoryQueue` and `PgQueue` (through `ko-api`'s adapters, which must forward the two
  methods) apply the rules: one refresh of a tenant leased at a time; refresh and erasure job
  never leased together, either way; a refresh does not pass an erasure job queued before it;
  an erasure job that waits for a refresh holds back the tenant's later jobs (lane order).
- `run_until_idle` starts every due refresh (`lease_refresh`) before each lane job and keeps
  them as futures of the drain's own task (`Beside`), polled together with the lease calls and
  the lane jobs: not spawned, so dropping the drain drops them, and a dropped refresh gives its
  lease back (`Held`, spec 0105). It returns only when no lane job is ready and every refresh it
  started has ended. `run_once` is one job: a due refresh to its end, else one lane job.
- The heartbeat is the `Lease` of the refresh's `Held`: it does not depend on the lane.
- Large futures are boxed at `run_once` and `run_until_idle` (`Box::pin`): the refresh path and
  the lane path side by side in one state machine overflow a test thread's stack.
- A refresh commits only `Pack` nodes and no edge (`ko-packs` `tx.put`/`delete_node`); the
  re-pin rule of `ko_conflict::repin` lets such commits through (see `crates/conflict/AGENTS.md`).
  `tests/refresh_beside_lane.rs` pins that shape against a real refresh.

## An ingest job and an erase of its source (spec 0187)

- `run_ingest` drops sources that are erased (`Graph::erased_sources`: tombstone, or key shredded) before
  it asks the pipeline, and when the pipeline fails with `GraphError::is_source_erased()` (the graph
  refused a commit that derives from one: the erase landed after the extractor read the text, during the
  model call or across a re-pin) it looks again and runs the pipeline for the sources left, at most once
  per source. A job whose sources are all erased finishes as done (no model call, no retry). The
  refusal itself is in `Tx::commit_at` (see `crates/graph/AGENTS.md`), so it holds for every writer.
- `Job::Detect` drops claims in their erased form (`Graph::erased_claims`) and is done when none is left.
  This is a head-of-job filter only: a claim erased after it runs is the conflict crate's to handle.
- Interview completion runs `run_ingest` inside its job and gets the same behaviour.
- Tests: `tests/erasure_gaps.rs` (a racer shreds the key and moves the head just before the extraction
  commit; the extractor's re-pin writes again with the text it read and the graph refuses it).

## Detection beside the lane (spec 0192, ADR 0020)

- An `Ingest` job is two stages when `Runtime::with_model_phase_in_flight(n)` is 2 or more (the
  default, `DEFAULT_MODEL_PHASE_IN_FLIGHT` = 2; 0 or 1 gives the single stage of before, byte for
  byte). Code: `src/worker/staged.rs`.
  - Stage one holds the lane: the extraction (`ko_interview::Extractor`) and its commit, the erased-source
    filter of spec 0187, the pack refresh queueing.
  - Stage two is a `Lane::Detached` future that the drain runs beside the next lane job (`Beside`;
    `run_once` awaits it). It takes the group's turn (`Flight::turn`), plans the checks
    (`ConflictEngine::plan_detect`, no lane, no write), takes the lane and applies the plan
    (`apply_detect`); a stale plan is made again (at most `MAX_REPLANS` = 2) and then `detect` runs on
    the lane. Then, on the lane: sweep, belief recompute, packs at delay 0, the metric, `mark_ingested`.
    Indexing and the trigger jobs run after the lane is let go. The lane is let go for the whole model phase.
- Groups of a tenant end in the order their extraction committed (`Flight` in `runtime.rs`: a watch-channel
  chain). Plans are therefore one at a time per tenant and each sees the claims of the groups before it.
  This is what keeps the candidates and the conflicts the same as with one lane.
- A tenant with `n` groups in flight is not leased more lane work (`run_lane_once`); other tenants are.
  The queue hands out several lane jobs of one tenant already (`next_lane_for_at`); nothing in a queue
  changed. A drain that is dropped drops its futures; the leases are abandoned (memory queue) or lapse
  (Postgres); the rerun is idempotent.
- A failure of stage one is the queue's rule as before (the head-moved retries are inside it). A failure
  of stage two for one job reruns the whole job once on the lane when it is a lost head race, otherwise
  it is the queue's rule; a coalesced group runs its jobs one by one on the lane.
- Not moved: the extraction's model call (it is inside `ko-interview`), beliefs, the sweep, the marker,
  packs at delay 0, `Remember`, `Job::Detect` (still on the lane).
- Beliefs are scored from the beliefs of the claims they link to, so their values depend on how many
  scoring passes ran and in which order (as with coalescing). Tests compare claims, statuses and
  conflicts, not beliefs, between the two shapes.
- Log lines (`target: "ko_worker::lane"`): "lane released" (what held it, ms) and "ingest group" (turn
  wait, off-lane ms, settle ms, replans); the load scripts read them.
- Tests: `tests/model_phase.rs` (a gated model: the lane takes the next save while checks wait, one group's
  checks at a time, an erase during the model phase, a dropped drain, another tenant),
  `crates/conflict/tests/detect_plan.rs`, `crates/control-pg/tests/lane_jobs_in_flight.rs`.

## Re-check pass (spec 0199)

- `Job::RecheckConflicts{tenant, pass}`: one batch (`DEFAULT_BATCH` = 8 claims, at most the calls left) per
  job. `worker/recheck.rs::run_batch` reads the pass node, takes the batch after the cursor, drops erased
  claims, runs `detect` through `CountingChat`, settles what was found (beliefs, stale packs), writes the
  cursor and counters (compare-and-set against the state it read) and enqueues the next batch at the back
  of the queue, so saves queued earlier run first (at most one batch ahead of a live save).
- Ceiling: `CountingChat` counts detection requests and refuses the one past `max_model_calls`
  (`NotPermitted`); the pass then ends `stopped_at_cap` without advancing the cursor. Settle's own calls are
  metered but not counted. `DEFAULT_RECHECK_MODEL_CALLS` = 500 (the API lowers it to the tenant's token
  quota left / 1,500 when one is set).
- Incremental: `start_recheck(ctx, ceiling, full, now)` begins a pass that covers what the last one did not
  reach and what was asserted since (`full`: everything); with nothing to cover it ends `done` with no call.
- Restart: the cursor is in the graph. `start_recheck` on a running pass with no job returns `Resumed`;
  `Job::Tick` calls `resume_orphaned_recheck`; a dead-lettered batch ends the pass as `failed`.
- `RecheckStart::AlreadyRunning` is an `Ok` variant (the API makes it a 409), not an error.
- The settle sweep is not run by the pass (one uncapped call per claim per open conflict; redundant).
- Tests: `tests/recheck.rs`.

## Files beside the lane (spec 0216)

- `ExtractFile` is leased like any lane job but runs beside the lane (`Lane::Detached`, at most
  `MAX_EXTRACT_READS` per process): `Files::prepare_extract` holds no lane; only
  `record_extract`, the index update and the queuing of the ingest take it. An item erased while
  it was read gets nothing written back. A part whose transcription failed is queued again as a
  new job (the file counts its own attempts), so a long file that keeps progressing is never
  dead-lettered by the queue's count. A dead-lettered `ExtractFile` marks its item `Failed`.
- A file's sources are ingested `FILE_INGEST_BATCH` (4) at a time: `Ingest` of a batch plus
  `IngestFile { from }` for the rest, at the back of the queue, so other work runs between batches.
  `IngestFile` of an erased file, or one no longer the company's knowledge, ends the chain. Repair
  leaves the sources of a waiting chain alone.
- `run_until_idle` looks at the queue again every `LOOK_AGAIN` (250 ms) while work beside the
  lane runs, so a long read does not hold up jobs queued after it.
- `Tick` runs `TenantRuntime::sweep_stuck_files` (Pending for `STUCK_FILE_AFTER` with no job
  waiting, leased or being read in this process: queued again up to `ko_files::MAX_REQUEUES`
  times, then `Failed` with `STUCK_FILE_REASON`), sweeps expired uploads in parts and media job
  dirs of dead processes.
- `Runtime::set_media_config` / `set_free_space_probe` change every tenant's `Files` (shared by
  clones); tests use them instead of the environment.
- Claim extraction itself was split into a plan and a write by spec 0225 and runs beside the
  lane in staged `Ingest` groups (and, since spec 0226, in a finished interview's ingest).

## Detect, re-check batches and interview work beside the lane (spec 0226)

- With `with_model_phase_in_flight` 2 or more, `run_lane_once` hands a lone `Detect`,
  `RecheckConflicts` or `InterviewWork` job to `worker/beside.rs` (`Lane::Detached`); `0`/`1`
  keeps `run_in_lane` (and `recheck::run_batch`, `work_interview` with `OnLane`).
- `Detect` and a batch take their `Flight` place on the lane at start (a batch reads its pass
  there: `recheck::begin`), plan beside the lane after their turn, apply and settle on the lane
  (`check_beside`: erased claims dropped before the plan and again before the apply; stale plan
  made again `MAX_REPLANS` times, then `detect` on the lane). A batch ends with `recheck::end`
  (same counters; the counted model also counts the requests of a plan made again). A lost head
  race reruns the job whole on the lane (`after_failure`).
- `InterviewWork` holds no lane while the interviewer's question is asked; its completion and
  flag writes take the lane (`InterviewLane::enter`), and a finished interview's sources go
  through the staged ingest (`start_group`, `extract_beside`, `finish_ingest`) inside the job. It
  counts toward the bound once it holds its interview's lock (`InterviewLane::working`), so a
  duplicate job that waits for the lock holds up nothing. Lock order: interview lock, then lane.
  A staged interview job is therefore never rerun with the lane held: a lost race is rerun beside
  the lane (`head_moved_retries` times), then the queue's rule.
- `DetectPlan::unchecked` (ko-conflict) carries the claims without a usable answer through
  `apply_detect`, so a batch beside the lane counts `unchecked` and `hold` as `detect` did.
- Tests: `tests/model_calls_beside_lane.rs`; `recheck.rs::live_saves_wait_for_one_batch_at_most`
  runs at cap 1 (the on-lane bound it states).
