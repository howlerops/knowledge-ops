# 0026: Wire connectors and skills into the runtime, worker and API

- **Wave:** 9
- **Crates:** `ko-worker`, `ko-api`
- **Depends on:** 0017, 0018, 0020, 0021, 0022
- **Plan reference:** `docs/PLAN.md` sections 5.2, 6.3

## Goal

Connectors and skills exist as libraries but nothing runs them. After this spec a tenant can
register connectors and skills, the worker syncs and ingests external content and runs
scheduled and event-triggered skills, and the API exposes them. The M2 demo test proves the
"easy data" path end to end.

## Files you own

- `crates/worker/**`, `crates/api/**`

Existing public signatures in both crates keep working; this spec adds. Lower crates are
read-only: if one needs a change, report it.

## Public API (additions)

`ko-worker`:

```rust
pub enum Job { /* existing variants */,
    Sync { tenant: TenantId, connector: String },         // one sync run, then Ingest for new sources
    RunSkill { tenant: TenantId, skill: SkillId, audience: PersonId, trigger: TriggerEvent },
    Tick { tenant: TenantId },                            // enqueue due skills and connector syncs
}

/// Connectors configured for a tenant. Built by the host; secrets never pass through jobs.
#[async_trait] pub trait ConnectorSource: Send + Sync {
    async fn connectors_for(&self, tenant: &Tenant) -> Result<Vec<Arc<dyn Connector>>, RuntimeError>;
}
pub struct NoConnectors;                                   // default
pub struct FixedConnectors(pub BTreeMap<TenantId, Vec<Arc<dyn Connector>>>);

pub struct RuntimeParts { /* existing fields */, pub connectors: Arc<dyn ConnectorSource>,
                          pub actions: ActionRegistry }
pub struct TenantRuntime { /* existing fields */, pub sync: SyncEngine, pub skills: SkillEngine,
                           pub connectors: Vec<Arc<dyn Connector>> }
impl TenantRuntime {
    /// Runs one sync for the named connector into the tenant scope and queues ingest of the
    /// new sources. Meters `SourcesIngested` when ingest completes (existing behaviour).
    pub async fn sync_connector(&self, name: &str, now: DateTime<Utc>) -> Result<SyncReport, RuntimeError>;
}
```

`RuntimeParts` gains fields, so keep `Runtime::in_memory(models)` working and add
`Runtime::in_memory_with(models, connectors, actions)`.

`ko-api` (all under `/v1`, same auth and error rules as 0018):

| Method and path | Does | Permission |
|---|---|---|
| `GET /v1/connectors` | configured connector names with last cursor and last sync report summary | `Admin` |
| `POST /v1/connectors/{name}/sync` | queue a `Sync` job (inline worker runs it) | `Admin` |
| `GET /v1/skills` | skills readable by the caller | `Read` |
| `PUT /v1/skills/{id}` | create or update a skill (validated) | `ManageSkill` |
| `POST /v1/skills/{id}/run` | run on demand for the caller | `RunSkill`, caller in audience |
| `GET /v1/inbox?limit=` | the caller's delivered skill runs, newest first | self |
| `POST /v1/briefs` `{name, cron, roles}` | create a brief from the ready-made definition | `ManageSkill` |

MCP: add tools `list_skills`, `run_skill` `{id}` and `inbox` `{limit?}` with the same rules.

## Behaviour

1. `Job::Sync`: resolve the connector by name from the tenant's list (unknown name fails the
   job); `SyncEngine::sync` with the Tenant scope; if `new_sources` is non-empty enqueue
   `Job::Ingest { cause: Cause::Connector { name } }`; if the report is not `done`, enqueue
   another `Sync` for the same connector (so a long backfill proceeds page by page).
2. `Job::RunSkill`: `SkillEngine::run` as the system for the audience person. A
   `NotInAudience` or `Disabled` result completes the job (logged), it does not retry.
3. `Job::Tick`: enqueue `RunSkill` for every `(skill, person)` from `SkillEngine::due`, and
   `Sync` for every configured connector. The host calls `Tick` on a timer; tests call it
   directly with a fixed `now`.
4. **Graph events.** After the worker completes an `Ingest` or `Settle` job, and after
   `resolve_conflict`, it calls `SkillEngine::triggered_by` for each commit produced and
   enqueues `RunSkill` for the matches. Commits caused by skills never trigger skills
   (already guaranteed by 0021).
5. Skill settings come from the tenant: `regulated` from `Tenant.regulated`; the allowed
   action list from a new optional `allowed_actions` set on `RuntimeParts` (default empty:
   no outbound actions).
6. Connector content is company knowledge under the connector's `restricted:<name>` label
   when the source system restricted it; nothing in this spec changes labels or scopes.
7. API responses never include connector tokens, cursors' internal JSON beyond an opaque
   string, or another person's inbox.
8. A failed sync (connector error) fails the job and follows the existing retry and
   dead-letter rules; pages already committed stay.

## Acceptance tests

`ko-worker` (`tests/`), with a scripted in-test `Connector` and a recording `Action`:

- `sync_job_ingests_new_sources_and_requeues_until_done` (1)
- `sync_unknown_connector_fails_job` (1), `sync_error_retries_then_dead_letters` (8)
- `tick_enqueues_due_skills_and_syncs` (3)
- `graph_event_triggers_skill_after_ingest` (4), `skill_commits_do_not_trigger_skills` (4)
- `run_skill_job_not_in_audience_completes_without_retry` (2)
- `regulated_tenant_runs_no_unlisted_actions` (5)

`ko-api` (`tests/`):

- `connectors_admin_only_and_no_secrets` (7)
- `skills_crud_run_and_inbox_over_http`
- `mcp_skill_tools`
- **`m2_demo`** (`tests/m2_demo.rs`), one scenario over HTTP: provision a tenant with a
  scripted connector holding two issues (one restricted) and one deleted item; admin
  triggers a sync; a member asks a question answered only by the unrestricted issue and
  gets a cited answer; the member cannot retrieve the restricted issue's content by search
  or ask while an admin cleared for `restricted:<name>` can; an interview reply contradicts
  the issue and a conflict opens; a brief created for members is run by `Tick` at a fixed
  time and appears in the member's `/v1/inbox` mentioning the conflict but not the
  restricted content; the ledger shows commits with `Cause::Connector` and `Cause::Skill`.
  As in 0018: if a step cannot pass because of a real gap in a lower crate, keep the
  assertion and report the gap with evidence; do not weaken it.

Workspace: `cargo clippy --workspace --all-targets -- -D warnings` clean and
`cargo test --workspace --no-fail-fast` with no failures (the existing M1 demo included).

## Out of scope

Real connector credentials and OAuth, a timer process, Slack as an interview surface, real
outbound actions.
