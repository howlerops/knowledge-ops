# Build ledger

The record of how this repository is being built: waves, specs, who implemented each and the
commit that landed it. Only the lead agent edits this file. Statuses: `planned`, `in progress`,
`landed`, `blocked`, `needs owner`.

## Waves

| Wave | Purpose | Gate to start |
|---|---|---|
| 0 | Foundations: workspace, agent guide, kernel contract, spikes | none |
| 1 | Base layer, parallel on the kernel: store, policy, models, belief scoring | 0001 landed |
| 2 | Access and structure: authorized graph access, ontology, control plane | wave 1 landed |
| 3 | Knowledge engines: belief engine, conflicts, packs | wave 2 landed |
| 4 | Capture and answering: ingest pipeline, interviews, answering | wave 3 landed |
| 5 | Runtime composition and worker | wave 4 landed |
| 6 | API (HTTP, SSE, MCP) and the end-to-end M1 demo test | wave 5 landed |
| 7 | Minimal UI | owner decision on spike 0003 |
| 8 | M2: connectors, skills and briefs, Slack, voice | wave 6 landed |
| 9 | M3: SSO/SCIM, erasure, regulated mode, Omnigraph backend, deploy | owner decision on spike 0002 |

## Specs

| Spec | Title | Wave | Model | Status | Commit |
|---|---|---|---|---|---|
| — | Workspace scaffold, agent guide, templates | 0 | lead | landed | 5c0f... (scaffold commit) |
| 0001 | Kernel types | 0 | sonnet | landed | c459f5e |
| 0002 | Spike: Omnigraph as embedded library | 0 | sonnet | in progress | |
| 0003 | Spike: nsh TSX web build | 0 | sonnet | in progress | |
| 0004 | Store trait, ledger, branches, merge (memory backend) | 1 | sonnet | landed | 5f0a037 |
| 0005 | Authorization: Cedar, labels, scopes, Authorized<T> | 1 | sonnet | landed | 6743f97 |
| 0006 | Model providers | 1 | sonnet | landed | 6743f97 |
| 0007 | Belief scoring (pure) | 1 | haiku | landed | 6743f97 |
| 0008 | Authorized graph access | 2 | sonnet | landed | 9cce96c |
| 0009 | Tenant domain ontology | 2 | sonnet | landed | 3ea1026 |
| 0010 | Control plane: registry, model config, metering | 2 | haiku | landed | a9d02c2 |
| 0011 | Belief engine | 3 | sonnet | landed | 54c7fae |
| 0012 | Epistemic conflicts | 3 | sonnet | landed | b86de0d |
| 0013 | Packs | 3 | sonnet | landed | 464e9c1 |
| 0014 | Extraction and ingest pipeline | 4 | sonnet | in progress | |
| 0015 | Interview agenda, autonomy, sessions | 4 | sonnet | in progress | |
| 0016 | Answering: router, ack, traversal | 4 | sonnet | in progress | |
| 0017 | Runtime composition and background worker | 5 | sonnet | planned | |
| 0018 | API server: HTTP, SSE steps, MCP, M1 demo test | 6 | sonnet | planned | |

## Log

Append-only. Newest last.

- 2026-12-02 — Wave 0 opened. Lead scaffolded workspace (15 crate skeletons, `scripts/check.sh`,
  dependency-direction check, CI). ADR 0001 (plan baseline) and ADR 0002 (Store trait with
  in-memory backend before Omnigraph) accepted.
- 2026-12-02 — Dispatched 0001 (kernel), 0002 and 0003 (spikes) in parallel.
- 2026-12-02 — 0001 landed (14 tests). Spec corrected: 14 kernel node types, not 15 (lead's
  counting error, found by the implementing agent). Added `Role.clearances` to the kernel so
  principals can be built from the graph.
- 2026-12-02 — Wave 1 dispatched: 0004, 0005, 0006 (sonnet), 0007 (haiku).
- 2026-12-02 — Layering changed: new crate `ko-graph` (authorized access) sits between
  store/policy and the engines; `ko-belief` moved above it. Specs 0008 to 0016 written.
- 2026-12-02 — 0005 (19 tests), 0006 (15 tests), 0007 (11 tests) landed. Notable choices by
  agents, accepted: Cedar evaluation errors deny; API keys redacted from HTTP error bodies;
  belief inputs hardened against NaN. 0010 dispatched early (depends only on 0006).
- 2026-12-02 — 0004 landed (21 tests). Wave 2 dispatched and landed: 0008 (21 tests), 0009
  (13 tests), 0010 (10 tests). Intermediate "WIP checkpoint" commits exist because a stop hook
  requires a clean tree while agents are mid-write; each spec still has its own verified
  landing commit.
- 2026-12-02 — Wave 3 landed: 0011 (10 engine tests, 21 in crate), 0012 (16 tests), 0013 (13
  tests). Wave 4 dispatched: 0014, 0015 (same crate, disjoint files), 0016.
- 2026-12-02 — Follow-ups raised by agents, not yet scheduled:
  - 0012: `resolve` reads through a View and writes through a Tx with its own head, so a
    commit landing between the two is not detected. Needs a Tx pinned to a commit in `ko-graph`.
  - 0011: `BeliefError` gained an `Ontology(String)` variant not in the spec contract.
  - 0013: `profiles` and `select_claims` also require a system ctx (stricter than the spec).
  - 0008: Person, Role and Scope nodes are readable tenant-wide; only personal scopes restrict.
