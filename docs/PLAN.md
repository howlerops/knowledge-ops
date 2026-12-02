# Knowledge Engine: Plan

Status: agreed in planning interview, 2026-12-02. Changes to this file go through a PR.

## 1. What we are building

A multi-tenant knowledge engine ("company brain") that captures two kinds of knowledge:

- **Easy data**: facts pulled from external systems (Slack, Drive/Notion, Jira/Linear, GitHub).
- **Hard data**: tribal knowledge captured by an AI interviewer whose interviews generate
  further interviews.

Everything lands in a per-tenant knowledge graph, typed by an ontology derived from that
tenant's business goals. The graph has a ledger of every change, git-like branches for new
ideas, and raises conflicts when captured knowledge disagrees. Answers are fast because they
are served from pre-packed, ontology-shaped summaries and a probability-ordered graph walk.

## 2. Decisions

| Area | Decision |
|---|---|
| Graph engine | Embed [Omnigraph](https://github.com/ModernRelay/omnigraph) (MIT, Rust, Lance). One graph per tenant. Pinned version, vendored fork if needed. |
| Runtime | Rust services in containers on Kubernetes. Tenant data in object storage (R2 or S3). Cloudflare at the edge only. |
| UI | [nsh](https://nsh.dev) with TSX; one codebase for web, desktop and mobile. tov.sh is not used (it is an experimental language, not a UI framework). |
| Tenant isolation | Siloed data, pooled compute: own graph, storage prefix, encryption key and ontology per tenant; shared stateless services. |
| Interviews | Text and voice in v1 on one interview engine. Text ships in M1, voice in M2. |
| Conflicts | Keep both claims, raise a Conflict, lower confidence in answers, generate a follow-up interview for the area owner. |
| Access control | Cedar policies over roles, teams, object types and sensitivity labels. Packs are built per label set. |
| Belief model | Belief score on every claim plus probability-ordered traversal. No full Bayesian network. |
| Ontology | Fixed kernel shared by all tenants; domain types generated from a goals interview on a branch, reviewed and merged by an admin. |
| Models | Provider trait with Claude as default, tenant-supplied keys, and self-hosted open-weight models in the cluster. |
| First demo | Interview-to-answer loop for one tenant (M1). |
| Repo | Agent-native: built and maintained by coding agents (section 9). |

## 3. Architecture

```
            nsh apps (web / desktop / mobile)        MCP clients / agents
                         |                                   |
                  +------+-----------------------------------+------+
                  |            api  (HTTP + WebSocket + MCP)         |
                  |   authn, tenant resolution, Cedar enforcement    |
                  +---+-----------+-----------+-----------+----------+
                      |           |           |           |
                 interview     answer      ingest      control
                  engine       engine     connectors    plane
                      |           |           |           |
                  +---+-----------+-----------+---+       |
                  |   knowledge layer (kernel,    |   tenant registry,
                  |   claims, beliefs, conflicts, |   keys, provisioning
                  |   ontology, packs)            |
                  +---------------+---------------+
                                  |
                     Omnigraph engine (embedded)
                                  |
                 object storage: one prefix + key per tenant
```

- **Stateless services** open a tenant's graph per request. A tenant id is resolved once at the
  API edge and carried in a `TenantCtx` type that every lower layer requires; there is no API
  that reads a graph without one.
- **Background workers** (extraction, belief updates, pack builds, connector sync, interview
  scheduling) consume a per-tenant job queue (NATS JetStream) and are idempotent.
- **Control plane** state (tenants, users, connector credentials, billing) lives in Postgres,
  separate from tenant knowledge.

## 4. Knowledge model

### 4.1 Kernel ontology (fixed, every tenant)

| Type | Purpose |
|---|---|
| `Person`, `Team`, `Role` | Who knows and who may see. |
| `Goal`, `Objective` | Business goals; the root that domain types and priors hang from. |
| `Source` | Origin of knowledge: an interview turn, a document, a Slack message, an issue. Immutable. |
| `Document` | External or uploaded artefact; chunks are Sources. |
| `Interview`, `Question`, `Answer` | The capture loop. A Question may be `spawned_by` a Claim, Conflict or gap. |
| `Claim` | An atomic, attributed statement about domain objects. The unit of belief. |
| `Perception` | A Claim marked as subjective (opinion, sentiment, commentary); attributed, never merged into fact. |
| `Conflict` | Two or more Claims that cannot both hold. Has an owner, status and resolution. |
| `Pack` | A pre-built summary for an ontology scope and label set. |

Kernel edges: `asserted_by`, `derived_from`, `about`, `supports`, `contradicts`, `supersedes`,
`spawned_by`, `serves_goal`, `owned_by`.

### 4.2 Domain ontology (per tenant)

Generated from the onboarding goals interview as Omnigraph schema types (for example
`Customer`, `Runbook`, `Pricing Rule`). Proposed on a branch; an admin reviews the diff and
merges. Later interviews may propose extensions the same way. Domain objects hold no facts
directly: their properties are projections of the currently believed Claims about them.

### 4.3 Ledger and branching

- Every write is an Omnigraph commit with actor, cause (interview, connector, agent, human) and
  the Sources it derives from. The ledger is the commit history; time travel gives "what did we
  believe on date X".
- `main` is accepted knowledge. Branches hold proposals: ontology changes, a new idea or
  what-if, a bulk import under review, an agent's working state.
- Two kinds of conflict are kept distinct:
  - **Structural**: three-way merge conflicts between branches. Surfaced in a merge review.
  - **Epistemic**: Claims that contradict each other, on any branch. Detected at write time
    (same subject and predicate with incompatible values, then an LLM check over nearest
    neighbours) and recorded as a `Conflict`.

### 4.4 Beliefs

Each Claim has `belief` in [0,1], stored as log-odds and updated incrementally:

- prior from source type and the asserting person's reliability for that ontology area;
- `supports` edges add evidence, `contradicts` edges subtract, discounted for non-independent
  sources (same person, same document lineage);
- time decay with a half-life set per ontology type;
- an owner's resolution of a Conflict is strong evidence, and feeds back into source
  reliability.

Updates are a deterministic function of the ledger, so beliefs can be recomputed and audited.

## 5. Capture

### 5.1 Interview engine

- An **agenda** per tenant ranks open Questions by expected information gain: coverage gaps
  against the ontology and goals, low-belief claims, open Conflicts, stale areas.
- A session picks an interviewee (by role, ownership and past reliability), runs an adaptive
  conversation, and writes turns as Sources.
- Extraction turns answers into Claims and Perceptions linked to domain objects, then into new
  Questions. This is the "interviews generate interviews" loop.
- Text and voice share the engine; voice adds streaming speech-to-text and text-to-speech at
  the edge of the session, and the transcript is the Source.
- Interviewees see and can correct what was extracted from them.

### 5.2 Connectors

Slack, Google Drive, Notion, Jira, Linear, GitHub. Each implements one trait: authenticate,
backfill, incremental sync, map to Sources, carry source permissions as sensitivity labels.
The same extraction pipeline produces Claims, with lower default priors for chatter than for
systems of record. Raw content stays in the tenant's storage prefix.

## 6. Answering

1. **Packs**: for each ontology scope (a domain object, a type, a goal) and each label set, a
   worker maintains a summary with citations to Claims and a belief-weighted digest of open
   Conflicts. Packs are rebuilt incrementally when underlying Claims change, and are
   hierarchical (object, type, goal, tenant).
2. **Traversal**: a question is mapped to ontology scopes, the matching packs are loaded
   first, then a best-first walk expands nodes by P(relevant) x belief, using hybrid search
   (vector + full text) for seeds, until the answer's confidence passes a threshold or a
   budget is hit.
3. **Answer**: cited, with confidence, with any open Conflict shown rather than hidden. A
   question the graph cannot answer becomes a Question on the interview agenda.

The same path is exposed over MCP so tenant agents can query and propose writes on a branch.

## 7. Tenancy and access control

- Per tenant: Omnigraph graph, storage prefix, envelope encryption key (KMS), ontology, Cedar
  policy set, job queue subject, model configuration.
- Users authenticate through OIDC/SAML; SCIM syncs groups into `Team` and `Role`.
- Cedar decides every read and write using principal (roles, teams), action, resource type and
  sensitivity labels. Labels sit on Sources and propagate to derived Claims (a Claim carries
  the union of its Sources' labels).
- Enforcement is at the knowledge layer, below every engine, so interviews, answers, packs and
  MCP share one path. Packs are keyed by label set; a user is served only packs whose label
  set they are fully cleared for.
- Cross-tenant tests are a permanent CI gate: every API is fuzzed with a second tenant's
  identifiers and must return nothing.

## 8. Models

A `ModelProvider` trait covers chat, structured extraction, embeddings, speech-to-text and
text-to-speech. Implementations: Anthropic (default), tenant-supplied keys for other hosted
providers, and an OpenAI-compatible endpoint for open-weight models served in the cluster.
Each tenant's configuration picks a provider per capability. An eval suite of golden
interviews, extractions and questions runs against every provider so quality differences are
measured, not assumed.

## 9. Agent-native repository

The repo is designed so coding agents can build it with humans reviewing outcomes.

- `AGENTS.md` at the root and in each crate: purpose, invariants, commands, what not to touch.
- `docs/adr/`: one decision record per architectural choice; agents add one before changing a
  decision in this plan.
- `docs/specs/`: one spec per work unit with acceptance tests written first. An agent task is
  "make this spec's tests pass".
- One command for everything: `just check` (format, lint, tests, cross-tenant suite, evals on
  recorded fixtures). It runs fully offline with a local object store and recorded model
  responses, so an agent can verify its own work in a sandbox.
- Small crates with narrow public APIs and types that make wrong code fail to compile
  (`TenantCtx`, `Authorized<T>`). Generated OpenAPI and TypeScript types for the UI.
- CI enforces the same `just check`, dependency direction between crates, and that every PR
  links a spec.
- Deterministic simulation tests for ledger, merge and belief logic.

### Layout

```
crates/
  kernel/        kernel ontology types, TenantCtx, ids
  store/         Omnigraph embedding, ledger, branches, tenant graph lifecycle
  policy/        Cedar integration, labels, Authorized<T>
  ontology/      domain ontology generation, diff, migration
  belief/        claim scoring and updates
  conflict/      detection and resolution workflow
  interview/     agenda, sessions, extraction
  packs/         pack build and invalidation
  answer/        traversal and answer assembly
  connectors/    connector trait + slack, gdrive, notion, jira, linear, github
  models/        ModelProvider trait and implementations
  api/           HTTP, WebSocket, MCP
  control/       tenant registry and provisioning
  worker/        job runner
apps/ui/         nsh TSX app
deploy/          Helm charts, local dev stack
evals/           golden sets and recorded fixtures
docs/            PLAN.md, adr/, specs/
```

## 10. Milestones

| | Outcome | Contents |
|---|---|---|
| **M0** | Agents can build here | Workspace, `AGENTS.md`, `just check`, CI, local dev stack. Two spikes with written ADRs: embedding Omnigraph as a library with a graph per tenant; nsh TSX web build talking to the API. |
| **M1** | Interview-to-answer demo | Kernel ontology, ledger, tenant provisioning, goals interview that generates a domain ontology on a branch, text interviews, extraction, beliefs, conflict detection with follow-up interview, packs, cited Q&A, roles + labels, minimal UI. |
| **M2** | Easy data and voice | Six connectors, label propagation from source permissions, voice interviews, MCP endpoint, branch and merge review UI. |
| **M3** | Production multi-tenant | SSO/SCIM, per-tenant keys, self-hosted model path, tenant model configuration, audit export, quotas, backup and restore, Helm release. |
| **M4** | Scale and polish | Desktop and mobile builds, pack and traversal performance work, reliability learning, admin analytics on coverage and conflicts. |

## 11. Risks and open items

- **Omnigraph is pre-1.0 (v0.14).** Its README documents a server and CLI; using the engine
  crate as a library, and opening many tenant graphs in one process, is unverified. M0 spike
  decides between embedding, running its server per tenant pool, or forking. All access goes
  through `crates/store` so the choice is contained.
- **nsh is v0.8** with no stated stability guarantee and little agent training data. M0 spike
  confirms the web build is good enough for a data-heavy app; fallback is a conventional web
  UI against the same API.
- **Pack count grows with label sets.** Cap distinct label sets per tenant and fall back to
  query-time filtering for rare combinations.
- **Self-hosted model quality** for extraction and interviewing may be materially lower;
  the eval suite sets a minimum bar per capability.
- **Reference not reviewed**: heyodoe.ai did not resolve from the planning environment, so
  nothing in this plan is drawn from it.
- **Not yet decided**: data residency regions, retention and right-to-erasure against an
  append-only ledger, consent and notice for recorded voice interviews, pricing and quotas.
