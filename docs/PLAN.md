# Knowledge Engine: Plan

Status: agreed in planning interviews, 2026-12-02. The M0 spikes are decided: ADR 0003
(embed Omnigraph as a library, pinned git revision), ADR 0004 (nsh TSX for the M1 web UI,
conventional web UI as fallback), ADR 0005 (agent hosts). See `docs/LEDGER.md` for build state. Changes to this file go through a PR.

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
| Interviews | Text and voice in v1 on one interview engine. Text ships in M1, voice in M2. Capture in the interviewee's language; the graph is English. |
| Interview autonomy | Per-tenant policy by topic sensitivity, interviewee role and campaign size, with autonomy earned per topic area. |
| Surfaces | nsh app, MCP (a headline surface, in M1), Slack (M2). |
| Conflicts | Keep both claims, raise a Conflict, lower confidence in answers, generate a follow-up interview for the area owner. |
| Access control | Cedar policies over roles, teams, object types and sensitivity labels. Packs are built per label set. |
| Belief model | Belief score on every claim plus probability-ordered traversal. No full Bayesian network. |
| Ontology | Fixed kernel shared by all tenants; domain types generated from a goals interview on a branch, reviewed and merged by an admin. |
| Models | Provider trait; the most capable model is the default for every job (ADR 0009: Claude `claude-fable-5-2`), tenant-supplied keys, and self-hosted open-weight models in the cluster. |
| First demo | Interview-to-answer loop for one tenant (M1). Tenant zero is our own team. |
| Scopes | Sub-graphs inside a tenant per team, person and external entity, federated at query time. |
| Governance | Facts auto-merge to `main`; structure, bulk imports, conflict resolutions and agent writes go through a reviewed branch. |
| Answer speed | Accuracy over speed, with an immediate personalised acknowledgement and visible tool steps. |
| Skills | Declarative tenant-defined skills with approved outbound actions; a brief is a scheduled skill (M2). |
| Erasure | Crypto-shredding of sources with ledger tombstones. |
| Residency | One US region at launch; region is a property of each tenant from day one. |
| Voice consent | Notice accepted each session; audio deleted after transcription and review. |
| People data | Reliability scores never shown; perceptions attributed, with a confidential option. |
| Compliance | Controls for SOC 2, ISO 27001 and HIPAA from M0; audits staged from M3. |
| Sign-in | Google and Microsoft OIDC from M1; SAML and SCIM in M3. |
| Delivery | Hosted SaaS only. |
| Licence | Open core: engine open, platform closed (section 9). |
| Pricing | Undecided by choice; all usage is metered per tenant from the start. |
| Build workflow | Agents implement spec PRs, a review agent checks, a human approves merges. |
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

| `Scope` | A sub-graph inside the tenant: a team, a person, or an external entity such as a customer. |
| `Skill` | A tenant-defined agent: instructions, allowed tools, triggers, delivery target. |

Kernel edges: `asserted_by`, `derived_from`, `about`, `supports`, `contradicts`, `supersedes`,
`spawned_by`, `serves_goal`, `owned_by`, `in_scope`.

### 4.2 Domain ontology (per tenant)

Generated from the onboarding goals interview as Omnigraph schema types (for example
`Customer`, `Runbook`, `Pricing Rule`). Proposed on a branch; an admin reviews the diff and
merges. Later interviews may propose extensions the same way. Domain objects hold no facts
directly: their properties are projections of the currently believed Claims about them.

### 4.3 Scopes

Every Source and Claim belongs to one or more Scopes. Packs are built per Scope, and a query
federates across the Scopes the asker may read.

- **Team** and **external entity** scopes hold shared knowledge under normal labels.
- A **person** scope has two parts. The *profile* (what they contributed and know) is visible
  to them and their management chain. The *private workspace* (drafts, notes) is visible only
  to them. Anything a person marks confidential gets a restricted label routed to HR or the
  area owner, and is not visible to their managers.

### 4.4 Ledger and branching

- Every write is an Omnigraph commit with actor, cause (interview, connector, agent, human) and
  the Sources it derives from. The ledger is the commit history; time travel gives "what did we
  believe on date X".
- `main` is accepted knowledge. Claims from interviews and connectors merge to `main`
  automatically; beliefs and conflicts handle their quality. Ontology changes, bulk imports,
  conflict resolutions, what-ifs and anything written by an agent or skill live on a branch
  that an owner of that area approves.
- Two kinds of conflict are kept distinct:
  - **Structural**: three-way merge conflicts between branches. Surfaced in a merge review.
  - **Epistemic**: Claims that contradict each other, on any branch. Detected at write time
    (same subject and predicate with incompatible values, then an LLM check over nearest
    neighbours) and recorded as a `Conflict`.

### 4.5 Beliefs

Each Claim has `belief` in [0,1], stored as log-odds and updated incrementally:

- prior from source type and the asserting person's reliability for that ontology area;
- `supports` edges add evidence, `contradicts` edges subtract, discounted for non-independent
  sources (same person, same document lineage);
- time decay with a half-life set per ontology type;
- an owner's resolution of a Conflict is strong evidence, and feeds back into source
  reliability.

Updates are a deterministic function of the ledger, so beliefs can be recomputed and audited.
Per-person reliability is an internal signal only: no API or UI exposes it.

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
- Interviewees see and can correct what was extracted from them, and can mark any statement
  confidential.
- **Autonomy policy**: rules keyed on topic sensitivity, interviewee role and campaign size
  decide whether the system invites someone directly or asks a lead to approve first. Defaults
  ship with the kernel and admins tune them. Autonomy in a topic area widens as interviews
  there are approved without changes, and narrows after rejections. Per-person rate limits
  always apply; anyone can start an interview themselves or decline one.
- **Languages**: people are interviewed in their own language. The original turn is the
  Source; Claims are normalised to English.
- **Voice consent**: the interviewee accepts a recording notice each session. Audio is deleted
  once the transcript has been reviewed; the transcript is the source of record.
- **Surfaces**: nsh app and MCP in M1, Slack DMs in M2.

### 5.2 Connectors

Slack, Google Drive, Notion, Jira, Linear, GitHub. Each implements one trait: authenticate,
backfill, incremental sync, map to Sources, carry source permissions as sensitivity labels.
The same extraction pipeline produces Claims, with lower default priors for chatter than for
systems of record. Raw content stays in the tenant's storage prefix.

### 5.3 Vault (uploaded files)

Added at the owner's request on 2026-12-03 (specs 0051, 0052; crate `ko-files`, not to be
confused with `ko-vault`, which holds keys and sealed bytes).

- Anyone can upload a file. It is stored sealed under its own key, its text is read (plain
  text, Markdown, CSV, DOCX, PDF; audio through speech-to-text), and it becomes a Source.
- An upload starts **personal**. Its owner can share it to a team or the company, or change
  its labels; nothing is shared by default.
- People record **perceptions** on a file (what they think of it, how far they trust it),
  with the same visibility choices as perceptions elsewhere.
- A file can be **attached** to a chat thread, an interview reply or one side of a conflict.
  In chat the answer cites it as `[A1]`; an attachment stays with its thread and writes
  nothing to the graph on its own.
- A file is **evidence, not truth**: claims extracted from it go through the same pipeline
  and belief model as any other source, and erasing the file erases what only it supported.
- Surfaces: Vault screen and composer attachments in the UI, `/v1/files`, MCP
  (`list_files`, `read_file`, `attach_file`), and files sent to the bot in a Slack DM.
- Not built: text from images and scanned PDFs (no OCR), drag and drop (the UI framework
  has no drop event).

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

### 6.1 Interaction: accuracy over speed

Thorough, well-cited answers matter more than latency. To keep slow answers comfortable:

- A lightweight **router** responds immediately with an acknowledgement written for this
  person and this request ("Got it Jacob, pulling the renewal terms for Acme now"), and
  decides the plan: packs only, traversal, or a clarifying question.
- Each step then streams as a visible event naming the tool in use (loading a pack, searching,
  walking the graph, checking a conflict), followed by the answer.
- The same event stream drives the nsh app, Slack and MCP progress notifications.

### 6.2 MCP

MCP is a first-class surface from M1: the same answer path, plus tools to contribute. Agents
act for a user, never exceed that user's permissions, and write only to their own branch,
attributed to both agent and user.

### 6.3 Skills and briefs (M2)

A Skill is declarative: instructions, the graph tools it may use, triggers (on demand, a
schedule, or a graph event such as a new Conflict), a delivery target (app, Slack, MCP), and
optionally outbound actions from a tenant-approved list (create an issue, post to a channel,
call a tenant's MCP server). No tenant code runs. A skill reads with the permissions of its
audience and writes knowledge only to a branch. Outbound actions are logged in the ledger and
are disabled by default in regulated mode.

A **brief** is a skill with a schedule: a role-specific digest of what changed, open
conflicts and what the reader should know.

## 7. Tenancy and access control

- Per tenant: Omnigraph graph, storage prefix, envelope encryption key (KMS), ontology, Cedar
  policy set, job queue subject, model configuration.
- Each tenant has a region; all of its data and processing stay there. Launch is one US region.
- Users sign in with Google or Microsoft (OIDC) from M1, with the workspace domain mapped to a
  tenant, on an open-source identity component we host. SAML and SCIM (groups into `Team` and
  `Role`, including the management chain) arrive in M3.
- Cedar decides every read and write using principal (roles, teams), action, resource type and
  sensitivity labels. Labels sit on Sources and propagate to derived Claims (a Claim carries
  the union of its Sources' labels).
- Enforcement is at the knowledge layer, below every engine, so interviews, answers, packs and
  MCP share one path. Packs are keyed by label set; a user is served only packs whose label
  set they are fully cleared for.
- **Erasure**: each Source's content is encrypted with its own key. Deleting the key makes the
  content unrecoverable; the ledger keeps a tombstone, derived Claims are retracted and
  affected packs rebuilt.
- **Metering**: interviews, sources ingested, model tokens, questions, skill runs and storage
  are recorded per tenant.
- **Compliance**: controls for SOC 2, ISO 27001 and HIPAA are designed in from M0 (encryption
  at rest and in transit, immutable audit trail, access reviews, change management through
  PRs, vendor rules). A tenant in **regulated mode** uses only self-hosted models or vendors
  under a signed agreement. SOC 2 audit starts when M3 ships; ISO 27001 and HIPAA attestation
  follow in M4 and after.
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

### Workflow

1. A human or planning agent writes a spec in `docs/specs/` with acceptance tests.
2. A coding agent implements one spec per PR.
3. A review agent checks the PR against the spec, this plan and the ADRs.
4. A human approves the merge to `main`.

### Open core

Open: `kernel`, `store`, `belief`, `conflict`, `ontology`, `packs`, `answer`, and a
single-tenant server with MCP. Closed: `control`, SSO/SCIM, `connectors`, voice, skills and
the hosted UI. The dependency-direction check in CI forbids open crates from depending on
closed ones, so the split into two repos stays mechanical. The `LICENSE` on `main` is
replaced with per-crate licences when the line is first published.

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
  answer/        router, traversal and answer assembly
  skills/        skill definitions, triggers, scheduler, outbound actions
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
| **M0** | Agents can build here | Workspace, `AGENTS.md`, `just check`, CI, local dev stack, compliance control baseline. Two spikes with written ADRs: embedding Omnigraph as a library with a graph per tenant; nsh TSX web build talking to the API. |
| **M1** | Interview-to-answer demo (tenant zero: us) | Kernel ontology, ledger, tenant provisioning with region, Google/Microsoft sign-in, goals interview that generates a domain ontology on a branch, text interviews with autonomy policy, extraction, beliefs, conflict detection with follow-up interview, scopes, packs, router with acknowledgement and tool steps, cited Q&A, MCP read and branch-write, roles + labels, metering, minimal UI. |
| **M2** | Easy data, voice, skills | Six connectors, label propagation from source permissions, voice interviews with consent, multilingual capture, Slack interviews and Q&A, skills with outbound actions, briefs, branch and merge review UI. |
| **M3** | Production multi-tenant | SAML/SCIM, per-tenant and per-source keys with erasure, self-hosted model path, regulated mode, tenant model configuration, audit export, quotas, backup and restore. SOC 2 audit begins. |
| **M4** | Scale and polish | Desktop and mobile builds, pack and traversal performance work, admin analytics on coverage and conflicts, second region, ISO 27001 and HIPAA attestation. |

## 11. Risks and open items

- **Omnigraph is pre-1.0 (v0.14).** Its README documents a server and CLI; using the engine
  crate as a library, and opening many tenant graphs in one process, is unverified. The M0
  spike reports findings; the fallback (its server per tenant pool behind `crates/store`, or a
  fork) needs the owner's decision before it is adopted.
- **nsh is v0.8** with no stated stability guarantee and little agent training data. M0 spike
  reports whether the web build is good enough for a data-heavy app; the fallback (a
  conventional web UI on the same API) needs the owner's decision before it is adopted.
- **Pack count grows with label sets.** Cap distinct label sets per tenant and fall back to
  query-time filtering for rare combinations.
- **Self-hosted model quality** for extraction and interviewing may be materially lower;
  the eval suite sets a minimum bar per capability.
- **M2 is large**: connectors, voice, Slack and skills together. It will be split into
  independently shippable specs, connectors first.
- **HIPAA constrains vendors**: every model and speech provider touching a regulated tenant
  needs a signed agreement, which is why regulated mode and the self-hosted path exist.
- **Outbound skill actions** are the main new attack surface (prompt injection from ingested
  content triggering an action). Actions are allow-listed per tenant, run with the audience's
  permissions and are logged.
- **Deferred by choice**: pricing model (usage is metered so any model remains possible).

## 12. References

- Omnigraph: storage, branching, Cedar policy, hybrid search.
- Odie (heyodie.ai): agent-led interviews, per-unit knowledge graphs federated into one index,
  MCP as the way to connect the brain to a company's own agents, briefs and skills.
