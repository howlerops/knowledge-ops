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
| 5 | Surfaces: API (HTTP + MCP), worker, end-to-end M1 demo test, minimal UI | wave 4 landed; UI needs owner decision on spike 0003 |
| 6 | M2: connectors, skills and briefs, Slack, voice | wave 5 landed |
| 7 | M3: SSO/SCIM, erasure, regulated mode, Omnigraph backend, deploy | owner decision on spike 0002 |

## Specs

| Spec | Title | Wave | Model | Status | Commit |
|---|---|---|---|---|---|
| — | Workspace scaffold, agent guide, templates | 0 | lead | landed | 5c0f... (scaffold commit) |
| 0001 | Kernel types | 0 | sonnet | landed | c459f5e |
| 0002 | Spike: Omnigraph as embedded library | 0 | sonnet | in progress | |
| 0003 | Spike: nsh TSX web build | 0 | sonnet | in progress | |
| 0004 | Store trait, ledger, branches, merge (memory backend) | 1 | sonnet | in progress | |
| 0005 | Authorization: Cedar, labels, scopes, Authorized<T> | 1 | sonnet | landed | 6743f97 |
| 0006 | Model providers | 1 | sonnet | landed | 6743f97 |
| 0007 | Belief scoring (pure) | 1 | haiku | landed | 6743f97 |
| 0008 | Authorized graph access | 2 | sonnet | planned | |
| 0009 | Tenant domain ontology | 2 | sonnet | planned | |
| 0010 | Control plane: registry, model config, metering | 2 | haiku | in progress | |
| 0011 | Belief engine | 3 | sonnet | planned | |
| 0012 | Epistemic conflicts | 3 | sonnet | planned | |
| 0013 | Packs | 3 | sonnet | planned | |
| 0014 | Extraction and ingest pipeline | 4 | sonnet | planned | |
| 0015 | Interview agenda, autonomy, sessions | 4 | sonnet | planned | |
| 0016 | Answering: router, ack, traversal | 4 | sonnet | planned | |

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
