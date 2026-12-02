# ADR 0003: Omnigraph as an embedded library, spike findings

- **Status:** accepted 2026-12-02 by the owner: option (a), embed as a library pinned to a git revision, with the listed conditions
- **Date:** 2026-12-02

## Context
Spec 0002 asks whether Omnigraph's engine can be used as a Rust library inside our services,
one graph per tenant, and what a `ko-store` backend on it would look like (PLAN section 11,
ADR 0002). This ADR reports the spike. It recommends; the owner decides.

Evidence tags: **[run]** verified by running code, **[src]** read in source, **[docs]** read in
the project's docs. "Not determined" means I could not find out.

Subject: `ModernRelay/omnigraph`, shallow clone of `main` at commit `c87de9c` (2026-12-02),
workspace version **0.17.2** (the plan says v0.14; the repository has moved on). Experiments
lived in a scratch directory outside this repository; nothing was added to our Cargo workspace.

## Findings

### Q1. Where the crates live and what the API is
- **crates.io is stale relative to git. [run]** `cargo search omnigraph` and the sparse index
  show `omnigraph-engine` at **0.8.0** (latest, not yanked), also `-compiler`, `-policy`,
  `-cluster`, `-server`, `-cli`, `-api-types` at 0.8.0. The git tree is 0.17.2. `omnigraph-gqt`
  (and `-core`, `-storage`, `-catalog`, `-seams`, `-planner`, `-mcp`) are **not on crates.io**
  (index returned 404 for `omnigraph-gqt`; the others were not individually looked up, so
  treat their absence as likely, not confirmed). The crates.io web API
  (`crates.io/api/v1/...`) returned 403 through the proxy; the index route worked.
  Consequence: to use 0.17.x we must depend on git (pinned rev) or vendor; the published 0.8.0
  was not evaluated and its API may differ.
- **Entry point [src]:** package `omnigraph-engine` (lib name `omnigraph`, `crates/omnigraph`).
  Eight workspace-internal crates sit under it (`-compiler`, `-policy`, `-storage`, `-seams`,
  `-core`, `-catalog`, `-planner`); a git dependency on the engine pulls them by path.
- **Public API [src, and exercised by running]:**
  - Open/create at a storage URI: `Omnigraph::init(uri, schema_source)`, `open`,
    `open_read_only`, `exists`, plus `*_with_storage` variants taking a `StorageAdapter`.
    URI forms: local path, `s3://`, `az://` (preview), `gs://` (embedded API only). [docs]
  - Schema: `plan_schema`, `apply_schema` / `apply_schema_as`. [src]
  - Work goes through `Session` (`Session::from_defaults(Arc<Omnigraph>, SessionSettings)`):
    `mutate_as`, `mutate_as_with_receipt` (named GQ mutation + `ParamMap`), `load_as` (JSONL,
    modes overwrite/append/merge), `query(ReadTarget, source, name, params)`.
  - Branches: `branch_create_as`, `branch_create_from_as`, `branch_list`, `branch_delete_as`,
    `branch_merge_as`, `branch_merge_dry_run`, `branch_merge_as_with_options(.., as_commit)`
    (propose an unpublished merge commit). Dry-run was not run. [src]
  - History: `list_commits(Option<branch>)`, `get_commit`, `merge_base`, `diff_page`,
    `commit_changes_page`, `poll_change_feed`, `entity_at`. Time travel via
    `ReadTarget::Snapshot(SnapshotId)` and `snapshot_at_graph_manifest_version`. [src]
    Branch write, fast-forward merge and `list_commits` were run; time-travel reads were not.
  - API is large and pre-1.0: `changelog.d/` has many `*.breaking.md` entries. [src]
- **Embedding friction [run]:** a consumer needs `#![recursion_limit = "256"]` or higher; the
  first build of my program failed with E0275 when a Session future was passed to
  `tokio::spawn` until I set `512`. The engine crate sets 256 itself with a comment about it.

### Q2. Many graphs in one process
- **Ran 1000 tenant graphs opened and written concurrently in one process [run]**, each in its
  own directory, with `Omnigraph::init` + one write: 1.7 s for 200, 10.1 s for 1000.
  Process RSS 133 MB baseline, 227 MB at 200 graphs, 605 MB at 1000 (about 0.47 MB per tiny
  graph). Threads stayed in the 40-70 range (no per-graph thread pool). Open file descriptors
  stayed at 10 (files are not held open between operations). Caveat: one-row graphs, local
  disk, no queries run, so caches were cold.
- **Cache budget is large per handle [docs]:** each open handle owns a Lance cache with
  capacity 6 GiB (index) and 1 GiB (file metadata); these are capacities, not preallocation,
  and have no setting. Docs say to limit how many graphs a process holds open and set a
  process memory limit. Real per-tenant cost under load: not determined.
- **Process-global state [src]:** a static registry keyed by root identity holds weak write
  queues, so two handles on one root in one process share write gating; a CPU budget
  (`cpu_threads`) is process-wide and read once at start. No cross-tenant sharing of data was
  seen, but the write-gate sharing means a tenant's graph must have a unique root.
- Cluster/server mode (`omnigraph-cluster`, `omnigraph-server`) serves N graphs per process
  under `/graphs/{id}`; docs prefer one server with N graphs over N servers. [docs]

### Q3. Merge conflicts [run, src, docs]
`branch_merge_as` returns `Err(OmniError::MergeConflicts(Vec<MergeConflict>))`. Run result for
two branches updating the same node:
`MergeConflict { type_key: "node:Claim", entity_id: Some("c1"), kind: DivergentUpdate, .. }`,
and nothing is published. Kinds [docs]: `divergent_insert`, `divergent_update`,
`delete_vs_update`, `orphan_edge`, `unique_violation`, `cardinality_violation`,
`value_constraint_violation`. Merge is three-way and entity-level; outcomes
`already_up_to_date`, `fast_forward` (run), `merged` (two-parent commit). Conflicts are
structural only; our epistemic conflicts remain ours to model.

### Q4. Cedar policy [src, docs]
Enforcement is **in the engine**, not only the server: every writing `Session` method calls
`enforce(action, scope, actor)` first. It is **opt-in**: `Omnigraph::with_policy(Arc<dyn
PolicyChecker>)`; with no checker installed everything is allowed (fail-open). With a checker
and no actor the call is denied. `omnigraph-policy` supplies a Cedar-backed `PolicyEngine`
(cedar-policy crate). Actions are graph/branch-scoped (`Read`, `Change`, `BranchMerge`,
`SchemaApply`, `Export`, ...). **There is no node-, type- or label-level read filtering in the
policy surface**, so our label-based access (PLAN sections 4.3, 6) is not provided by it.
Not run.

### Q5. Build and run [run]
- Toolchain: the repo pins Rust 1.97.1 (`rust-toolchain.toml`); an unpinned stable 1.97.0
  also exists here. I built with `cargo +1.97.1`. Edition 2024.
- **protoc did not block the build [run]**: protoc is not installed and the dependency tree
  compiled (lance-file 15 and lance-table 15 have no `build.rs`; generated code is shipped).
  No vendored-protoc feature was needed.
- No other system library was needed (no OpenSSL error; the tree uses reqwest/object_store
  defaults, which I did not inspect further).
- **Cold build of the test program, release profile, 4+ cores: 43 min 40 s wall, 100 min
  CPU.** This exceeded the 20 minute guidance; I let it finish because it was producing
  evidence. After a program-only error fix, the rebuild took 1 min 28 s. About 2,000
  compilation artifacts (Lance 15, DataFusion 55, Arrow 59, Cedar, object-store clouds).
- **Binary size:** 354 MB unstripped, **245 MiB stripped** (release, default profile, no LTO,
  with the `aws`, `azure`, `gcp` Lance features the workspace enables). Build output was 3.8 GB.
- Test program (kept in the scratch directory, `probe/`): init a graph, apply a schema, write on
  `main`, `branch_create_as("feat")`, write a node on `feat` with actor `agent:a`, merge into
  `main` with actor `agent:merger`, list commits, force a conflict, then open 1000 tenants.
  All steps behaved as documented.

### Q6. Licences [src]
Every workspace crate declares `license = "MIT"` and the repository `LICENSE` is MIT
(copyright EQTR, Inc. and Omnigraph contributors). Transitive dependency licences (Lance,
DataFusion, Arrow: Apache-2.0 upstream; Cedar: Apache-2.0) were **not audited**; the repository
has a `deny.toml`, which we have not run.

## Mapping our needs onto Omnigraph

| Our need | Omnigraph | Gap |
|---|---|---|
| Per-tenant graph | One graph per storage root; one `Omnigraph` handle per tenant. [run] | None found at 1000 graphs, small data. |
| Per-tenant storage prefix | The graph URI: `s3://bucket/<tenant>/graph.omni` etc. [docs] | Per-tenant KMS key is a bucket/prefix concern outside the engine. Not determined whether `*_with_storage` can inject per-tenant credentials. |
| Commit actor | `actor_id` on every `*_as` call, stored on `GraphCommit`. [run] | None. Free-form string, so use a stable id such as `agent:ingest`. |
| Commit cause (interview, connector, agent, human) | **No field.** `GraphCommit` has only id, branch, parents, actor, timestamp, manifest version, kind. [src] | Encode in `actor_id` (e.g. `connector:slack`), or write a `Provenance` node in the same mutation. |
| Sources a write derives from | **No field.** | Model as `derived_from` edges in the same atomic mutation (plan already has this kernel edge). The commit id is only known after the write, so store the link as a property, or a follow-up commit. |
| Time travel ("believed on date X") | Snapshots by commit id or manifest version; commit `created_at` in microseconds. [src] | Date-to-commit lookup is ours (scan `list_commits`). Cleanup can delete old versions; retention must be a policy. |
| Labels on nodes | No label concept beyond node types and interfaces; a property such as `labels: [String]` is supported (`[T]` lists). [docs] | Label-based filtering and the Cedar label model are ours. Engine policy is branch-scoped only. |
| Branch per proposal, three-way merge | Native. [run] | Entity-level conflicts only. |
| Structural conflict list | Typed `MergeConflicts`. [run] | Map to our `Store` error type. |

## Decision
Proposed (owner to decide), spec 0002 options:

**(a) Embed as a library, pinned to a git revision, behind `ko-store`.** Recommended.
**(b) Run its server per tenant pool:** not recommended now; the in-process results above
show no need, and it adds a network hop and a second auth layer. Keep as the fallback if
(a) hits a limit under production load.
**(c) Fork:** not now. Revisit only if upstream stops being maintainable against.

Conditions for (a):
1. Depend on a pinned git rev, not crates.io (0.8.0 is stale); vendor the tree into a mirror if
   offline or reproducible builds matter.
2. `ko-store` owns provenance (cause, sources) as graph data, because commits carry only an actor.
3. `ko-policy` owns label filtering; install the engine `PolicyChecker` for branch-level rules
   only, and always pass an actor, since no checker means allow-all.
4. Cap open graph handles per process (LRU) and set a process memory limit.
5. Treat it as a heavyweight dependency (see Consequences).

## Consequences
- The `Store` trait from ADR 0002 maps cleanly: commits, branches, merge and time travel all
  exist. A first Omnigraph backend is feasible without changing the trait, with the provenance
  encoding decided up front.
- CI cost: a cold build is about 45 minutes and 3.8 GB; a 245 MiB stripped binary. Put the
  Omnigraph backend in its own crate behind a feature flag, cache `target/`, and keep the
  in-memory backend as the default for all other crates' tests (AGENTS.md rule 5 and 8).
- Pre-1.0 with frequent breaking changes: pin and upgrade deliberately.
- Branch-level policy only: the label model stays in our code.

## Not determined
- Behaviour on S3/Azure/GCS (only local disk run); per-tenant credentials and KMS integration.
- Per-graph cost with realistic data and warm caches; behaviour under concurrent writers per tenant.
- Time-travel reads, `branch_merge_dry_run`, and a Cedar policy install were read, not run.
- Whether the published 0.8.0 crates offer a usable embedded API (not built).
- Transitive dependency licence audit; supply-chain review of the git tree.
- Whether `omnigraph-gqt` is needed for embedding (crate not published; not evaluated).

## Alternatives considered
Server per tenant pool behind `ko-store` (option b); fork (option c); coding directly against
Omnigraph's API (rejected in ADR 0002); the in-memory backend only (not a production store).
