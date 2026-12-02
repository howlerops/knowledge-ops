# Build ledger

The record of how this repository is being built: waves, specs, who implemented each and the
commit that landed it. Only the lead agent edits this file. Statuses: `planned`, `in progress`,
`landed`, `blocked`, `needs owner`.

## Waves

| Wave | Purpose | Gate to start |
|---|---|---|
| 0 | Foundations: workspace, agent guide, kernel contract, spikes | none |
| 1 | Base layer, parallel on the kernel: store, policy, models, belief | 0001 landed |
| 2 | Knowledge layer: ontology, conflict, packs, control | wave 1 landed |
| 3 | Capture and answering: interview, answer | wave 2 landed |
| 4 | Surfaces: api (HTTP + MCP), worker, minimal UI, end-to-end M1 demo test | wave 3 landed |
| 5 | M2: connectors, skills and briefs, Slack, voice | wave 4 landed, spikes decided |
| 6 | M3: SSO/SCIM, erasure, regulated mode, Omnigraph backend, deploy | owner decisions |

## Specs

| Spec | Title | Wave | Model | Status | Commit |
|---|---|---|---|---|---|
| — | Workspace scaffold, agent guide, templates | 0 | lead | landed | 2nd commit on branch |
| 0001 | Kernel types | 0 | sonnet | in progress | |
| 0002 | Spike: Omnigraph as embedded library | 0 | sonnet | in progress | |
| 0003 | Spike: nsh TSX web build | 0 | sonnet | in progress | |

## Log

Append-only. Newest last.

- 2026-12-02 — Wave 0 opened. Lead scaffolded workspace (15 crate skeletons, `scripts/check.sh`,
  dependency-direction check, CI). ADR 0001 (plan baseline) and ADR 0002 (Store trait with
  in-memory backend before Omnigraph) accepted.
- 2026-12-02 — Dispatched 0001 (kernel), 0002 and 0003 (spikes) in parallel.
