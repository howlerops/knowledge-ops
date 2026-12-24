# ko-api

HTTP, SSE and MCP surface; authn and tenant resolution. Spec: `docs/specs/0018-api.md`.

Read the root `AGENTS.md` first.

## Commands

    cargo test -p ko-api --no-fail-fast
    cargo clippy -p ko-api --all-targets -- -D warnings
    cargo build -p ko-api --bin ko-server

Dev server (in-memory, refuses to start without a model key; never logs the key or token):

    ANTHROPIC_API_KEY=... KO_DEV_TOKEN=dev-secret cargo run -p ko-api --bin ko-server
    curl -H 'Authorization: Bearer dev-secret' localhost:8080/v1/me

Provider: `KO_PROVIDER` (`anthropic` default, or `openai` with `KO_MODEL`, `KO_OPENAI_BASE_URL`, optional `OPENAI_API_KEY`).
Env: `KO_BIND` (127.0.0.1:8080), `KO_DEV_TENANT` (dev), `KO_DEV_ADMIN_EMAIL`
(admin@dev.example), `KO_DEV_TOKEN` (required), `KO_MODEL` (claude-fable-5-2), `RUST_LOG`.

## Invariants

- Thin: handlers authenticate (`auth::Authed`), build the caller's `TenantCtx` and call
  `ko-worker`'s runtime. No engine logic here.
- The tenant comes only from the bearer token (`Authenticator` -> `Identity`). No body, query
  or path field selects a tenant. Unknown person in the tenant is 403.
- Errors are `ApiError` `{error, code}` with fixed messages (`error.rs`); the `Display` of a
  lower error is only logged (5xx). A node the caller may not read is a 404 identical to a
  missing one (reads go through `View`). Someone else's interview is also 404.
- Branches, diffs, merge and the ledger need `Action::Merge` (lead/admin): they show
  cross-person metadata. Diff entries are filtered per node through the caller's view.
- `/v1/ask`: a `StepSink` forwards each `Step` into an mpsc channel feeding the SSE response;
  the engine runs in a spawned task, so `ack` is flushed before the rest of the work. The
  `data:` of an event is the step's inner payload (the event name carries the variant).
- MCP agent writes go to `agent/<agent id>` only (`propose_claim`); main is protected by the
  graph layer. The default agent id is the first 16 bytes of SHA-256(token).
- Inline worker (`worker_inline`) runs queued jobs to idle after successful mutations.
- Bodies are limited to 1 MiB (`ApiJson`, and a `DefaultBodyLimit` layer for `/mcp`).
- Tests drive the router with `oneshot`; no sockets. `tests/common` holds the scripted model
  (`MockChat` keyed on `Purpose`) and the HTTP helpers.
- `m1_demo` keeps all ten spec steps and fails fast; do not weaken them.

## Connectors and skills (spec 0026)

- Routes live in `src/skills.rs`: `GET /v1/connectors`, `POST /v1/connectors/{name}/sync`
  (both `Action::Admin`; sync returns 202 and the inline worker runs it), `GET /v1/skills`,
  `PUT /v1/skills/{id}`, `POST /v1/skills/{id}/run`, `GET /v1/inbox`, `POST /v1/briefs`.
  MCP adds `list_skills`, `run_skill`, `inbox` over the same helpers (`skills_for`, `run_for`,
  `inbox_for`).
- A skill the caller cannot read is a 404 on run; a readable skill they are not in the
  audience of is 403 `not_in_audience`; invalid definitions are 400 `invalid_skill` with
  `details.issues`. Connector errors never reach a body (`connector_failed`).
- The connector list shows the cursor as an opaque string and the last sync summary only.
  Connector credentials live in the host's `ConnectorSource` and never reach this crate.
- Skill bodies use the kernel serde forms: triggers `"on_demand"`, `{"schedule":{"cron":".."}}`,
  `{"graph_event":{"event":".."}}`; delivery `"app"`, `"mcp"`, `{"slack":{"channel":".."}}`.
- `m2_demo` keeps all its steps; the model double for `Purpose::Skill` echoes the reference
  data of the prompt, so the test checks what the engine actually gave the model.

## Serving and dev bootstrap (spec 0030)

- `src/serve.rs`: `serve(state, addr)` binds, logs the bound address only and runs until
  SIGTERM, SIGINT or (when configured) idle exit; see "Shutdown, idle exit and the tick" below. `dev_bootstrap(runtime, cfg, now)` provisions the dev tenant and admin, or on a
  restart reuses the tenant (found by slug) and the admin (found by email, case-insensitive,
  added with the admin role if missing), and returns `DevTokens` for the token. A tenant that
  exists but is not `Active` (a crash between registry create and bootstrap) is an error, not
  repaired. `DevBootstrap` hides the token in `Debug`. The tenant's display name is `KO_DEV_TENANT_NAME` if
  set, else the slug with its first letter capitalised (spec 0037; `DevBootstrap` is unchanged).
- `ko-server` (`main.rs`) is these two plus the runtime, over the in-memory store or (`KO_STORE=postgres`,
  spec 0121, below) Postgres. The other persistent server is
  `ko-server-omnigraph` in `backends/omnigraph` (it needs `KO_DATA_DIR`). Both hold
  `background_work()` across the start-up `reindex_all` and end with
  `Runtime::shutdown_timeout(5 s)`, so a stuck blocking task cannot keep the process past the
  platform's kill time.
- `dev_bootstrap_is_idempotent` is a unit test in `serve.rs` (restart = new `Runtime` over the
  same store and registry).

## Chat, memory and the learning loop (spec 0033)

- Routes live in `src/chat.rs` (threads, `/v1/threads/{id}/ask` SSE, captures, corrections,
  ratings, memory, people). `ChatError` maps in `error.rs::chat`: unknown thread, turn, memory,
  proposal or person is 404 (outsiders never see "forbidden" for a thread), `not_owner` and
  `read_only` are 403, `already_decided` and `owner_immutable` are 409, `NotCited` is 400.
- A thread ask checks the thread and the viewer role before streaming, so those are plain
  HTTP errors. The stream is the `/v1/ask` events, then `turn` (the stored turn) and, when
  offered, `capture`. With the inline worker the `Remember` job runs before the stream closes.
- A stored turn's `steps` replay the stream as `{event, data}`; hidden turns are
  `{hidden: true, index, asker, at}` and nothing else. The caller's own capture offer and
  rating are read back through their own view on `GET /v1/threads/{id}`.
- `/v1/me` has `can` (`merge`, `resolve_conflict`, `manage_skill`, `admin`), from the
  authorizer. `/v1/questions` rows have `asks`. MCP `ask` takes an optional `thread`.
- `serve::models_from_env` / `models_from(lookup)` pick the provider (`KO_PROVIDER` anthropic
  or openai; see its doc comment). Keys are never logged.
- `m3_demo` walks every step of spec 0033 over HTTP with a scripted router (`World::hook`).

- (0034) `/v1/search` and MCP `search` return knowledge types only (`views::knowledge_types`:
  ontology types, `Topic`, `Claim`, `Document`, `Person`). The `noted` SSE event has
  `kind` (`preference` or `knowledge`). `dev_bootstrap` capitalises the admin's display name.
  `evals/run.py` drives these routes; see `evals/README.md`.

## Serving the UI and the scripted server (spec 0035)

- `src/ui.rs`: `router_with_ui(state, dir)` (and `serve`/`serve_with_ui`, which read `KO_UI_DIR`)
  serve the built web UI as the router's fallback. A missing directory or `index.html` is a
  startup error (`UiError`). `/v1/*`, `/mcp`, `/healthz` never fall through to the UI; a path with
  an extension and no file is 404; any other unmatched path is `index.html`. Responses carry
  `UI_CSP` and the nosniff, no-referrer and frame-deny headers (reasons in ADR 0008). `ApiState`
  is unchanged on purpose (`backends/omnigraph` builds it literally).
- `examples/ko-server-scripted.rs`: TEST ONLY. Includes `tests/common/mod.rs` by path, so the
  browser suite and the HTTP tests share one scripted model. Loopback only, fixed tokens.
  `node apps/ui/tests/run-real.mjs` starts it.
- Model fixtures must satisfy their request's `json_schema.required` (the runtime retries and
  then falls back otherwise); the test world uses an instant sleeper and a fixed seed.
- The `unanswered` event carries `reason` (spec 0036).

## Model providers as a tenant setting (spec 0038)

- `src/model_settings.rs`, routes (admin = `Action::Admin`, via `skills::require_admin`):
  `GET|PUT|DELETE /v1/settings/models`, `POST /v1/settings/models/test`, and `GET /v1/models/current`
  (any member). `src/presets.rs` holds the presets as data (add a row to extend) and embeds
  `evals/summary.json` (`include_str!`; `python3 evals/compare.py` regenerates it, `--check`
  fails when stale). An evaluation is matched by model name; the preset id breaks ties.
- Errors: 400 `unknown_preset`, `bad_request`, `bad_base_url` (fixed text, never the URL),
  `api_key_required`, `not_permitted_in_regulated_mode`; 429 `rate_limited` (`details.retry_after_seconds`);
  501 `not_configured` when the runtime has no `TenantModels` (for example `backends/omnigraph`
  today). A key is write-only: it appears in no response, error, log or ledger entry (tests
  `model_settings.rs::the_key_never_appears...` capture responses and tracing output).
- The test endpoint does not apply the regulated-mode gate (it sends no tenant data); saving and
  using do. Every change writes a commit on `main` (a `ModelSettingsChange` node, label
  `internal`, actor = the admin) with provider and model, never the key.
- `ko-server` builds `Runtime::in_memory_with_tenant_models` over the env-selected models and
  reads `KO_ALLOW_PRIVATE_MODEL_HOSTS`. `tests/common` has `FakeProvider` (OpenAI-compatible,
  127.0.0.1, free port, modes for each error) and `World::with_host_policy`; `ko-server-scripted`
  starts one (printed as `fake provider: ...`), allows private hosts, and has a regulated tenant
  (`regco-admin-token`).
- `Answered.model` (`{provider, model}`, from the chat model's `info()`) is in the `answer` event and
  stored turns; absent in older turns.

## Sign-in: OIDC, cookie sessions, SCIM (spec 0040)

- `src/signin.rs`: `SignIn` (builder; `from_env` reads `KO_OIDC_ISSUER`, `KO_OIDC_CLIENT_ID`,
  `KO_OIDC_CLIENT_SECRET`, `KO_OIDC_NAME`, `KO_OIDC_ALLOWED_DOMAINS`, `KO_PUBLIC_URL`,
  `KO_INSECURE_COOKIES=1`) is attached with `SignIn::wrap(bearer)`, which returns the
  `Arc<dyn Authenticator>` for `ApiState`. `ApiState` is unchanged: `Authenticator::sign_in()`
  has a default `None`, so `backends/omnigraph` compiles as is (and has no OIDC until it calls
  `SignIn::from_env(..).wrap(..)`).
- Routes: `GET /auth/config`, `GET /auth/login?return_to=`, `GET /auth/callback`,
  `POST /auth/logout`. State, nonce, PKCE verifier and return_to stay server side behind the
  HMAC-signed `ko_login` cookie (Path=/auth, 10 min, single use). A refused callback redirects to
  `/?signin_error=<code>` (codes in `apps/ui/src/state/session.ts`). `return_to` must be an
  absolute path (not `//`, no backslash or control characters). `/auth/*` is rate limited per
  peer address (60/min; proxies are not trusted, `serve` uses connect info).
- Request auth (`auth.rs`): an `Authorization` header means bearer only; otherwise the
  `ko_session` cookie. Cookie requests other than GET/HEAD/OPTIONS need `X-Requested-With: ko`
  and `Origin` equal to `KO_PUBLIC_URL`'s origin (or the `Host` when unset): 403 `csrf`.
- SCIM (`src/scim.rs`, logic in `ko-auth`): bearer `kosc_<tenant>_<random>`, only its SHA-256
  is in the tenant's `SecretStore` (`scim_token`). `PUT /v1/settings/scim/token` (admin) shows
  it once; `GET /v1/settings/scim`, `DELETE .../token`. Auto-provisioning of unknown people is
  on exactly while the tenant has no SCIM token.
- `src/directory.rs`: `Directory` over the graph. People are `Person` nodes; `ScimUser` and
  `ScimGroup` are `internal`-labelled nodes only the system principal reads.
- Tests: `tests/auth.rs` drives the router with `FakeOidc` (`ko-auth` testkit). The scripted
  server serves the fake provider (`fake oidc: ...`, identity chosen by
  `GET <fake>/fake/identity?email=&name=&verified=`).

## Erasure, voice, admin, Postgres, Slack (spec 0048)

- `ApiState` did not change (the omnigraph tests build it literally). What is new rides in
  `ApiExtras { quotas, slack }`, attached as an `Extension<Arc<ApiExtras>>` by `router_with`,
  `router_with_ui_and` and `serve_with`; `router()` uses the defaults (no limits, no Slack).
- `src/config.rs`: `assemble(get, Backend, models, dev_token)` is the one place both server
  binaries read the environment (`KO_DATABASE_URL`, `KO_VAULT_DIR` + `KO_MASTER_KEY`,
  `KO_MODEL_MAX_CONCURRENCY`, `KO_EMBEDDINGS_*`, `KO_STT_*`/`KO_TTS_*`, `KO_QUOTA_*`, `KO_SLACK_*`,
  `KO_ALLOW_PRIVATE_MODEL_HOSTS`). Every variable is in `docs/DEPLOY.md` section 6, the chart
  and the compose file: keep them together. `vault_from` is the vault rule: both variables, or
  neither with a dev token (memory graphs get an in-memory vault, persistent graphs get none and
  erasure answers 501 `erasure_unavailable`), or a start error. `PgJobQueue` adapts
  `ko_control_pg::JsonJobQueue` to the worker's queue; tests use a fake. Postgres itself is
  untested without `KO_TEST_DATABASE_URL`.
- Routes: `DELETE /v1/sources/{id}` (its author or an admin; unreadable and missing are both 404),
  `POST /v1/people/{id}/erase` (admin), `GET /v1/interviews` (own; an admin sees all, without
  what was said), `POST /v1/interviews/{id}/voice`, `GET /v1/roles` and
  `PUT /v1/roles/{role}/clearances` (admin; the `internal` label is refused),
  `GET /v1/audit?since=&until=&cursor=&limit=` (admin, JSON lines, `X-Next-Cursor`),
  `POST /v1/admin/reindex` (admin, 202), and `GET /v1/settings/slack`,
  `PUT /v1/settings/slack/team`, `PUT|DELETE /v1/settings/slack/users/{slack_user}` (admin).
- Voice is ordered for safety (`interviews.rs::voice`): who (the interviewee, else 404), status
  (open, else 409), audio type (415), declared size (413), quota (429), speech configured (501),
  and only then is the body read (still bounded) and sent to the provider. A test with a
  counting fake provider asserts a refused request sends nothing.
- Audit (`audit.rs`): erasure, role changes and replies are their own commits; actions that
  write nothing else (reindex, each export page, Slack mapping, an erase that found the source
  already erased) write an `AuditEntry` node labelled `internal` via `audit::record`. Entries
  hold ids and counts, never content. Writes use `tx_on_behalf` with the caller as actor and
  retry on `HeadMoved`.
- Quotas (`quota.rs`): per tenant and UTC day from the meter, checked before the work; the call
  that crosses the limit completes, the next one is a 429 `quota_exceeded`. Questions count
  against both limits, every other model call against tokens only.
- Slack (`slack.rs`): the team-to-tenant and user-to-person mapping lives in the tenant's vault
  as secrets (`slack_team`, `slack_user:<ID>`), set by admins; an unmapped team or user reads
  nothing. `ApiSlackDirectory` scans the registry for the team.
- Search (`views.rs::search`) does not offer retracted claims. A retracted claim still holds its
  own statement text in the graph (graph crate design), so erasure is not text-free there.
- `ko-server-scripted` has an in-memory vault so the browser tests can erase a source, and a
  statement (`ERASABLE`) that exists to be erased.

## Uploaded files (spec 0052, `files.rs`)

- Routes: `POST/GET /v1/files`, `GET/DELETE /v1/files/{id}`, `GET .../text`, `.../content`,
  `POST .../perceptions`, `.../share`, `PUT .../labels`, `POST|GET /v1/interviews/{id}/attachments`,
  `POST /v1/conflicts/{id}/evidence`; thread asks take `attachments`; MCP tools `list_files`,
  `read_file`, `attach_file`. Every file route is a call made as the caller; an item the caller may
  not read is a 404 everywhere (never 403). No vault configured is 501.
- Upload is ordered like voice: token, declared size (413) and storage quota (429,
  `KO_QUOTA_STORAGE_BYTES`, computed from live item sizes so erased files free space), only then the
  body, bounded again while it streams. The upload route has its own body limit over the router's.
- Download is always an attachment, `nosniff`, a sandboxing CSP, and the type found from the bytes.
- Audit entries for upload, share, relabel, perceive, attach and erase hold ids, sizes and counts.
- Diffs are read with `Graph::diff` (redacts erased claims), never `store.diff`.
- Thread reads show attachments the reader may see and a `hidden` count; names of files a reader
  may not see are `null` in `attachments_used`. `ko-server-scripted` answers a question with an
  attached file by citing it as `[A1]`.

## Interview work (spec 0062, ADR 0013)

- `POST /v1/interviews/{id}/reply`, `/complete`, `/retry` and `GET /v1/interviews/{id}` return the
  interview with a `work` object. 202 while work is queued/running/failed, 200 when done.
  `?wait=` holds the request (cap 25 s). Never log reply text.
- The inline worker (`worker_inline`) drains the queue in a background task, not in a request.

## Surface gaps (spec 0065)

- `GET /v1/conflicts` lists open conflicts; `?include=closed` lists the others (resolved, or
  `dismissed`). Every conflict row has `closed_reason` (null when open). A conflict closed because a
  side was erased or corrected is `dismissed` with `closed_reason` = `ko_conflict::WITHDRAWN_REASON`
  ("a side was withdrawn"), no owner decision and no resolver. Its `summary` was written from both
  statements, so a closed conflict whose side is gone shows a fixed line instead of the summary.
- File bytes: `GET /v1/files/{id}/content` always worked with a bearer token (same checks as a cookie:
  the caller's own view, a 404 for what they may not read). What was cookie-only was the browser: a
  download is a navigation, which cannot send `Authorization`, and a token must not go in a URL.
  `POST /v1/files/{id}/download-link` (`download.rs`) gives a ticket URL (`...?ticket=`), 256 random
  bits, kept as a SHA-256, one file, one use, 60 s, in this process only. Redeeming it makes the same
  reads as that person's bearer token; an `Authorization` header always wins over a ticket (a bad token
  is 401, never a fall back). Same response headers on every path (attachment, nosniff, sandbox CSP).
- A person may only put labels they are cleared for on a file (`403 label_not_held`, at upload and
  relabel): the clearance check on a read has no exception for the uploader, so the file would vanish
  from their list. Someone cleared (lead, admin) can add it; a cleared person relabelling someone
  else's file hides it from them, as intended.
- `POST /v1/interviews/{id}/voice?wait=` transcribes in the request, then is the text route: the
  transcript is stored as the reply, the answer is queued, the response is the interview with `work`
  (202 or 200). `transcript` keeps its voice meaning (what was heard); the interview's lines are
  `conversation`. `audio` is only set when the work was done within `wait` (the one synthesis call
  made in the request); otherwise null.

## Erasure follow-through (spec 0068)

- Erase responses (source, person, file) gain `purge` and `purge_days`; `GET /v1/admin/erasures` (admin)
  lists ids and times newest first. `KO_ERASURE_PURGE_DAYS` (1..=365, default 30; outside is a
  startup error) is read in `config.rs`. The scripted server needs no seed: the UI test erases first.

## Erasing what a person typed (spec 0069)

- `POST /v1/people/{id}/erase` also blanks the person's Slack conversation turns
  (`ko_slack::erase_person`) and their chat turns, thread titles, thread summaries and memories
  (`ChatEngine::erase_person_text`), each in a commit with an `ErasureMark`, then queues
  `Job::PurgeErased`. The response gains `slack_turns` and `chat_turns` (counts blanked now; a repeat
  says 0). `purge` covers those commits too. Test: `tests/erase_person_text.rs`.

## Several server processes (spec 0070)

- Download tickets sit behind `TicketStore` (`download.rs`): `MemoryTickets` (no `KO_DATABASE_URL`)
  and `PgTicketStore` over `ko_control_pg::PgTickets`. The store is `ApiExtras.tickets` (default:
  memory, so `router()` is unchanged); `config::assemble` picks it. The process-wide
  `Tickets::global()` is gone. A store that cannot be reached refuses (issue `None` is a 503, take
  `None` a 401); it never opens.
- `PgJobQueue::unfinished` is real, so repair and purge see jobs another process queued.
- `ko-server` calls `dev_bootstrap_in_memory`: a registered tenant with no graph in this process
  (a restart, or a second process on one database) gets an empty graph. The dev admin's person id
  is derived (v5) from tenant slug and email, so processes agree on the admin. `dev_bootstrap`
  (persistent hosts) still errors on a missing graph.
- `tests/two_processes.rs` starts two real `ko-server` binaries (loopback, ports 21001..21900) on a
  private schema of `KO_TEST_DATABASE_URL`, with a fake OIDC provider. Graphs are not shared: a file
  uploaded to one is a 404 on the other. The jobs used are ones that need no graph content
  (`Remember` of a missing turn logs one line per run, which the test counts).

## Person erase response (spec 0072)

- `POST /v1/people/{id}/erase` also blanks capture proposals, feedback comments, skill runs, the
  resolution notes the person typed and the interviewer's text in their interviews (each in its
  crate, one marked commit each) and queues the purge. The response gains `capture_proposals`,
  `feedback`, `skill_runs`, `resolution_notes`, `interview_turns`. `tests/erase_person_rest.rs`.

## Jobs and several processes (spec 0075)

- `SharedJobQueue` = `PgJobQueue` plus `next_for` / `waiting_outside` (tenant-filtered leasing).
  `assemble` (config.rs) builds the Postgres queue with it and with
  `PgQueue::with_lease(pool, job_lease_from(get)?)`, so `KO_JOB_LEASE_SECS` reaches the lease.
- `serve_with` spawns `spawn_drain(runtime, job_poll_from(env))` when `worker_inline` is true.
  `drain_on(runtime, ticks)` is the same loop driven by explicit ticks (tests, no clock).
- Tests: `tests/drain.rs`; `tests/two_processes.rs::holding` (two runtimes, one Postgres, one
  store each; needs `KO_TEST_DATABASE_URL`).

## The bot's replies in Slack (spec 0077)

- `POST /v1/people/{id}/erase` also deletes, with `chat.delete`, the bot's replies in Slack to that
  person's questions (`SlackSurface::erase_replies`, from `ApiExtras::slack`). The response gains
  `slack_replies: {deleted, pending, failed}`: `deleted` were removed in this call or Slack said
  they were already gone; `pending` were refused (rate limit, missing scope, network) and stay
  recorded by channel and `ts` only; `failed` were refused five times and stay recorded. Nothing
  counted `deleted` is still in Slack. With no Slack configured recorded replies count `pending`.
- Retry: the next erase call for the person, `POST /v1/admin/slack/replies/retry` (admin, this
  tenant, includes `failed`), and `SlackSurface::retry_pending_deletions(now)` for a host timer
  (all active tenants, skips `failed`). No timer is wired: `serve.rs` (not part of spec 0077's lane)
  would call it on an interval, see the report. `ko-worker` cannot do it (it sits below `ko-slack`).
- The person's own messages in Slack are theirs to delete: the bot cannot, and they remain. Deletion
  needs the bot token's `chat:write` scope, nothing more.
- Test: `tests/erase_person_product.rs` makes every record through routes (`/slack/events`, chat,
  captures, ratings, interviews, skills, conflict resolve) and scans every version after the purge.
  Not made that way: a skill's outbound action arguments and outcome (no action is registered in the
  test world), voice interviews. The interviewee's replies are sealed sources (vault), not graph text.

## Blocked purge in the erasure JSON (spec 0082)

`purge` in the erase responses and `GET /v1/admin/erasures` gains `blocked:
"storage_cannot_purge_safely"` only while the store refuses to purge on its storage. The state
stays `pending` (`overdue` after the period). Never a path, bucket name or text.

## Testing a blocked purge over HTTP (spec 0085)

`WorldOptions::store` (default `None`: in-memory) runs a world over a test-supplied store;
`common::refusing::Refusing` is one that refuses the purge as unsafe while `blocked` is set.
The HTTP clock is the real one, so an overdue erasure is made through the runtime with an old `now`.
Test: `the_erase_response_and_the_listing_say_blocked_over_http` (`tests/erasures.rs`).

## Acknowledged writes survive concurrent writers (spec 0093)

- Every write request still runs `settle` (a drain) when `worker_inline`; the worker's
  per-tenant lanes keep those drains from racing (see `crates/worker/AGENTS.md`). A drain that
  finds the tenant's lane busy returns without waiting: its job is run by the drain holding
  the lane before that drain returns.
- Writes in `routes.rs` on head moved: `branch_post` (merge into `main`) is tried up to 10
  times, then answers `409 head_moved`. `resolve_conflict`, `create_interview`,
  `start_interview`, `interview_action` (decline, approve, reject) and `propose_ontology`
  return `409 head_moved` at once (the conflict resolution is several writes, so it is not run
  again blindly). None answers 200 for a write that was not stored. The chat save and
  correction paths (`chat.rs`, outside `routes.rs`) retry inside `TenantRuntime`.
- `tests/concurrent_writes.rs`: 8 and 64 writers each save a distinct fact and every
  acknowledged one must be a stored claim, no job dead-lettered; and two tenants, one stuck
  in a held commit (an await, not a sleep), the other completes first. The hook of the test
  world is called under a mutex, so a test cannot block a model call to stage "stuck": hold a
  store commit instead (`gated::Gated`).

## Dev access and change requests (specs 0097, 0100, 0220 to 0223, ADR 0015 layer 3)

- `src/dev.rs` (+ `src/dev/{access,dispatch,store,pg,flow,requests,shape,callback,upload,canary,people}.rs`,
  `screen_map.md`, `shape_prompt.md`). `ApiExtras.dev: DevSettings` (`Default`: nobody, no CI,
  memory store, system clock, shaping off; `ApiState` is unchanged). The wire contract is
  `docs/specs/0220` C1 to C11; names there are fixed (add, never rename).
- Who: an engineer is anyone in `KO_DEV_ACCESS` (server settings, read only) or an `engineer`
  row of the in-app list; a `shaper` row may file and follow only their own requests. Operators
  (`KO_DEV_OPERATORS`) edit the list (`/v1/dev/access`, audit rows written in the same
  transaction). `GET /v1/me` adds `dev_role`, `dev_operator`, `dev_unread`. Everything else is the
  same 404 as an unknown path (no list, no token, no role, another person's request for a shaper).
- Flow: filing stores a request `shaping` (shaping on) or `planned` (off, the default: the plan is
  the person's own words, no questions, confidence `not_checked`). Nothing is built before
  approval (`/approve`), which applies the caps (429 `run_budget_spent`, scope person or everyone,
  calendar months in UTC by the injectable clock), counts a build in `dev_runs` and dispatches or
  waits (`waiting: "slot"` under `KO_DEV_MAX_RUNNING`, `"not_configured"` with `NoDispatcher`).
  `/revise` (a follow-up, iteration + 1, same branch) and `/looks-good` (action `ready`) dispatch
  too. Waiting requests go in order after any result, cancel or approval, and once lazily on the
  first dev call or `/v1/me` after start (no `serve.rs` hook). A dispatched request with no word
  for `KO_DEV_RUN_STALE_MINUTES` is `failed` with `LOST_REASON` and frees its slot.
- Dispatch sends the ten C10 inputs as JSON values (`DispatchRequest`: action, lane, iteration,
  plan, follow_up, pointed added). `DispatchError` prints fixed text and at most an HTTP status;
  the person sees `DISPATCH_FAILED`. `KO_DEV_DISPATCH_TOKEN` is a `ko_auth::Secret`. With `KO_DEV_APP_ID` and `KO_DEV_APP_PRIVATE_KEY` set instead, `dev/github_app.rs` signs a ten-minute JWT as the App and asks for an installation token limited to the repository and `actions: write`; it keeps it until five minutes before its end and drops it on a 401. Half an App is a startup error. The key, JWT, token and response bodies are never logged or shown.
- CI talks back on `POST .../result` (HMAC `t=..,v1=..` over `"<t>." + body`), `PUT
  .../canary/{canary_id}` and `PUT .../iterations/{n}/screenshots/{before|after}` (the MAC also
  covers `"PUT <path>."`, the path rebuilt from the parsed parameters). A result for an older
  iteration is 200 `{changed:false, stale:true}`; a newer one is 409 `already_reported`; merged and
  closed ignore the iteration. Reasons are C3's sentences (`callback::reason_text`). Bundles are
  unpacked with the zip limits of 0222 rule 6 into a hidden directory and renamed; `fs4` reads the
  volume's free space (`KO_MIN_FREE_MB`).
- Store: `ChangeRequests` (`MemoryRequests`, and `PgChangeRequests` over
  `ko_control_pg::PgDevRequests` when `KO_DATABASE_URL` is set). Updates take a closure returning
  `Effects` (events, notifications, counted or returned builds, files to drop) written in one
  transaction. Both stores pass one behaviour suite (`tests/dev_store_pg.rs`).
- Notifications go to the requester (and review ones to engineers), and by mail when
  `KO_MAIL_*` and `KO_PUBLIC_URL` are set: the title, never the description; a mail failure is quiet.
- Erasure: `dev::erase_requester(&dev, tenant, person)` blanks a person's name, slug and address
  on their requests (name becomes `ERASED_NAME`). It is not yet called from `admin.rs`
  `erase_person` (not a dev file); the lead wires it after `state.auth.revoke`.
- Ledger: `dev_request.filed|approved|dispatched|failed|cancelled|lane|...` and `dev_access.*`
  (ids, status, never text or addresses).
- Tests: `tests/dev_{access,canary,runs,shape,preview,people,store_pg}.rs` share `tests/dev_kit/`
  (a recording dispatcher, signed callbacks and uploads, `MockChat`, `RecordingMailer`, a
  per-test Postgres schema). Postgres tests skip without `KO_TEST_DATABASE_URL`. No test calls
  GitHub, a model or a mailer.

## Customisation as data (spec 0098)

Source: `src/custom.rs` (routes, storage, merge) and `src/custom/schema.rs` (the allow-list).
Nothing in an item is evaluated, rendered as markup or fetched; this section is also what a
person's agent reads to write items.

- **Items.** `kind` (`settings`, `keys`, `theme`, `layout`), `name` (1-64 chars: letters, digits,
  space, `.-_`), `scope` (`personal`, `team:<team id>`, `org`), `author`, `version` (from 1),
  `content` (JSON object, at most 64 KiB compact), `content_sha256` (SHA-256 hex of the compact
  JSON with object keys sorted; content has integers only), `mandatory` (org only), `updated_at`.
  A team copy also has `shared_from {item, version}`. Ids are client-chosen UUIDs.
- **Routes** (all signed in): `GET /v1/custom/effective`; `GET /v1/custom/items?scope=&kind=`
  (no content; `scope` is `personal`, `org`, `team` or `team:<id>`); `GET|PUT|DELETE
  /v1/custom/items/{id}`; `POST .../share {team}`, `.../enable`, `.../disable`. `PUT` takes
  `{kind, name, scope, content, mandatory?}`, scope `personal` or `org` only; update needs
  `If-Match: <current version>` (428 without, 412 `version_mismatch` with `current_version`;
  create takes no `If-Match`). Kind and scope never change (409). Refusals are 422 `invalid_item`
  with `details {path, reason}`; `path` is a JSON pointer (`/content/light/accent`, `/name`).
- **Schemas (strict; unknown fields and ids are refused).**
  - `settings`: `theme_mode` system|light|dark; `density` compact|comfortable; `text_size`
    small|medium|large; `ui_scale_percent` integer 80-150; `sidebar_collapsed`, `reduce_motion`,
    `send_on_enter` bool; `start_screen` one of the screens except `settings`.
  - `keys`: command id -> chord string or `null` (unbind). Commands: `nav.<screen>` (ask,
    interview, vault, questions, conflicts, ontology, ledger, memory, settings), `thread.new`,
    `composer.focus`, `sidebar.toggle`, `evidence.toggle`. Chord: `mod|ctrl|alt|shift|meta` (each
    once) `+` key; key is one of a-z 0-9 `/ , . ; [ ] - = ?`, f1-f12, or enter, escape, tab,
    space, backspace, delete, up, down, left, right, home, end, pageup, pagedown, plus. No chord
    twice in one item.
  - `theme`: groups `theme`, `light`, `dark`. `light`/`dark`: the colour tokens of
    `apps/ui/theme.json` (bg, surface, surface-2, border, text, text-2, accent, accent-soft,
    on-accent, warn, warn-soft, danger, danger-soft, ok, background, foreground) -> hex colour
    (`#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA`). `theme`: lengths `radius`, `radius-control`,
    `radius-card`, `radius-bubble`, `radius-composer` (`0` or a number with px (max 64) or
    rem/em (max 8)); font stacks `font-sans`, `font-mono` (at most 8 families: system keywords,
    plain names, or `'quoted names'`).
  - `layout`: `{ "root": node }`; node = `{id, size?, grow?, direction?, children?}`; `id` is a
    screen (the nine screens above) or a panel (topbar, sidebar, main, thread, composer,
    evidence), each once; `size` 0-2000, `grow` 0-12, `direction` row|column; screens are
    leaves; depth at most 6, at most 64 nodes.
  - Every string, key or value, is refused if it holds `<`, `>`, control characters, `\`,
    `javascript:`, `vbscript:`, `url(`, `image-set(`, `data:`, `://`, `@import`, `expression(`.
- **Effective order:** mandatory org, personal, team items the caller turned on, non-mandatory
  org, built-in default. Merge: settings, keys and theme by key (theme keys are `group.token`);
  a layout whole from the highest source that has one. Inside one source, the newest item wins a
  key. Built-in defaults: all `settings` keys, `keys.composer.focus = "/"`; theme and layout have
  none (the app's shipped `theme.json` and shell apply). Items that fail validation now are left
  out and listed under `skipped` (`id, kind, name, scope, version, reason, path`).
- **Who may write.** Personal: its author. Team copy: made by `share` by the personal item's
  author, only for a team they are in (403 `not_in_team`); the copy is pinned to the shared
  version, sharing again moves the same copy (id derived from team and source) to the new version;
  its author, a lead of that team (role `lead` and member) or a tenant admin removes it. Org:
  tenant admins only (`Action::Admin`), including `mandatory`. A mandatory item cannot be
  disabled (409 `mandatory`); enable/disable of a non-team item is 409 `not_team_item`.
- **Privacy.** Personal items: author only (the admin gets 404 too). Team items: members of the
  team, and tenant admins (so they can remove them). Everything else, and every id of another
  tenant, is a 404 identical to a missing id.
- **Storage.** `CustomItem` nodes (id = item id; props `kind name scope author version content
  content_sha256 mandatory updated_at source_item source_version`) and `CustomEnable` nodes
  (`person`, `item`) in the tenant graph on `main`, label `internal`, read and written through the
  system principal with the caller as the commit's actor, pinned to the head that was read
  (`tx_on_behalf_at`; on `HeadMoved` the decision is made again, so `If-Match` is exact).
- **Ledger.** Sharing (`custom_share`), org put/delete (`custom_org_put`, `custom_org_delete`),
  mandatory changes (`custom_mandatory_change`) and team removal (`custom_team_remove`) are in the
  same commit as the change: an `AuditEntry` node (item, kind, scope, version, content_sha256)
  and the commit message `audit: <action> item= version= sha256= scope=`, which `GET /v1/audit`
  shows. Never the name or content. Personal edits write no ledger entry.
- **Erasure.** `erase_person_customisation(rt, &ctx, person)` (exported; needs `Action::Erase`)
  deletes the person's personal items and choices and clears the author of team and org items
  they wrote, in one commit with an `ErasureMark` (spec 0100, below). The admin erase route calls
  it.

## Canary bundles, the CI callback, erasing customisations (spec 0100)

Source: `src/dev/callback.rs`, `src/dev/canary.rs`, `src/ui.rs`, `src/custom.rs` (erase), `admin.rs`.

- **Configuration** (`config::dev_from`): `KO_DEV_CALLBACK_SECRET` (at least 32 characters, not
  trimmed; needs `KO_DEV_REPO`, else a start error naming the variable) and `KO_UI_CANARY_DIR`
  (must exist, else a start error). Both are held in `DevSettings` (`callback`, `canary_dir`).
  The secret is a `ko_auth::Secret`: never logged, in no error, response, ledger entry or `Debug`.
  Add both to `docs/DEPLOY.md`, the chart and the compose file with the other variables.
- **Callback** `POST /v1/dev/requests/{id}/result`: body is `scripts/dev/write_result.py`'s
  `result.json`, exactly its seven keys (others are 400). Header
  `X-KO-Signature: t=<unix seconds>,v1=<lowercase hex>`, `v1 = HMAC-SHA256(secret, "<t>" + "." +
  raw body)` (CI: `printf '%s.%s' "$t" "$body" | openssl dgst -sha256 -hmac "$KO_DEV_CALLBACK_SECRET"`).
  Order: secret unset is a 404 like an unknown path; body read (at most 16 KiB, else 413); the
  signature is checked (`Mac::verify_slice`, constant time) and the timestamp must be from 600 s
  ago to 60 s ahead of `DevSettings.clock`; every failure is the same 401 `invalid_signature`; only
  then the id, JSON and fields. The body's `request_id` must equal the path id (so a signed body
  cannot be replayed on another request). `opened` with `check: failed`, or `check_failed`, is
  `check_failed`; `refused` and `failed` take a `reason` code from `write_result.py` and store
  fixed text. `branch` must be `dev/<id>`; `pull_request_url` must be
  `https://github.com/<KO_DEV_REPO>/pull/<n>` (stored rebuilt from the configured spelling). A
  `canary_id` (`^[a-z0-9]{8,40}$`) only on `opened`/`check_failed`, and one request owns it.
  Applied: 200 `{id, status, changed: true}` and a ledger entry `dev_request.<status>` (actor
  system, `by` null). The identical body again: 200 `changed: false`, nothing written. Another
  result for a reported request: 409 `already_reported`; a canary id added to an otherwise
  identical report is allowed once. `ChangeRequests::report` and `::with_canary` are new trait
  methods (defaults: refuse / scan); a Postgres store must implement `report` in one transaction.
  Known gap: the ledger entry is written after the record changes; if it fails the call is a 500
  and the retry is a replay, so that one entry is not rewritten.
- **Canary** (`POST|DELETE /v1/dev/canary`, `DevAuthed`: a 404 for anyone else): POST
  `{canary_id}` needs the shape (422), one of the caller's own requests holding it and a bundle on
  disk (both the same 404); sets `ko_canary` (HttpOnly, SameSite=Lax, Path=/, 8 h, Secure when the
  URI is https or `X-Forwarded-Proto` says so, so the proxy must send it) and writes
  `dev_canary.selected`. The cookie is not signed, so `ui::respond` re-checks on every request that
  carries it, and serves the normal UI silently unless all hold: not an API path, a valid session
  or bearer, dev access now, the id is one of that person's own requests', and the bundle is a real
  directory (not a symlink) directly under the canary directory with a regular `index.html`.
  Files are resolved with `regular_file` (real path inside the bundle; also for `.br`/`.gz`
  siblings). Bundle responses get `Cache-Control: no-store` and `X-KO-Canary`. `GET /v1/me` has
  `canary` (the id in force, else null).
- **Erasure.** `custom::erase_person` writes one commit: deletes the personal items and
  choices, rewrites team/org items without the author, and an `ErasureMark::text` naming those
  items as blanked. The purge removes every older version of the deleted nodes (non-kernel type,
  so they become tombstones) and gives older versions of a kept item the unattributed props, so
  an old version of a kept item shows its current content, not what it held then. `ErasedCustomisation.commit`
  goes into the purge set in `admin::erase_person`, which also reports `custom_items`,
  `custom_unattributed`, `custom_choices`. A copy shared from a personal item keeps the shared
  name and content (that is what sharing was). Tests: `tests/customisation_erase.rs`,
  `tests/dev_canary.rs`.

## Shutdown, idle exit and the tick (specs 0103, 0104)

- `serve_with` reads `ServeSettings::from_env`: `KO_SHUTDOWN_GRACE_SECONDS` (25), the idle policy
  (`KO_EXIT_WHEN_IDLE_SECONDS`, `KO_WAKE_INTERVAL_SECONDS`) and `KO_TICK_SECS` (900; 0 off).
  SIGTERM and SIGINT stop accepting, wait for requests in flight and jobs within the grace period
  and return `Ok`; the idle monitor (`idle.rs`) triggers the same stop. `ko-server` refuses
  `KO_EXIT_WHEN_IDLE_SECONDS` (memory graphs would be lost). Every time comes from a `Clock`;
  tests move it by hand (`tests/idle_exit.rs`, `tests/tick.rs`).
- Duties the monitor asks (`Duty::status` -> `Idle`, `Busy(reason)`, `DueAt`): jobs queued or
  leased, erasures pending, the purge check's first pass, background work, Slack retry, and
  the tick. A duty due before the next wake keeps the process up; one due later waits for the
  wake. Anything unreadable is `Busy`: when in doubt it stays up. `/healthz` shows
  `next_due_at` (a timestamp only), reused for 30 s.
- The tick (`serve.rs`): `TickScheduler::pass` queues one `Job::Tick` per tenant in
  `Runtime::served_tenants` that is active, has no tick queued or leased
  (`JobQueue::unfinished`) and whose last tick from this process is over an interval old. First
  pass at start, then every min(interval, 60 s). It stops with the shutdown signal, not after the
  jobs finish. `Job::Tick` itself (ko-worker) queues due `RunSkill`s, one `Sync` per connector
  per tick, the purge retry and the popular pack refresh; nothing due means no model call.
- `TickDuty` reports the earliest scheduled work: a connector sync at the next tick (a tenant with
  connectors), the first due scheduled skill within the look-ahead (the wake interval, else seven
  days) no earlier than the next tick. The timer alone is not a duty. Skill time comes from
  `SkillEngine::due`, sampled every 55 minutes and halved to a minute (the worker has no "next
  due" question; a never-run skill is due only inside the hour after a cron time, so the answer
  is not monotone). A tenant with no enabled scheduled skill costs one graph read.
  With connectors, a `KO_TICK_SECS` below the wake interval keeps the process up.

## Jobs outlive requests; ledger races; honest acknowledgement (spec 0106)

- `routes::settle` runs the inline drain in a spawned task and awaits it. A client that goes away
  drops the request, not the job: the task is detached and finishes. Never run
  `Worker::run_until_idle` inside a request's own future. (`spawn_worker` stays for the 202 routes.)
- Every ledger write (audit, SCIM, model settings, CI results) goes through
  `audit::commit_retrying`: the closure begins a transaction on the current head, so each try is
  against the new head; the bound is `audit::LEDGER_TRIES` (100, as `JobRetry`). Do not add a
  fixed small loop. When the bound is hit the answer is `503 ledger_busy` ("the change was stored,
  but its entry ... could not be written"), never a bare 500: the audited write is already stored.
- Save responses that queue work (`POST /v1/captures/{id}/save`, `POST /v1/turns/{id}/correct`,
  `POST /v1/files`) carry `work`: `"stored"` (no job of the tenant waits or runs, from
  `JobQueue::unfinished`) or `"accepted"` (jobs of the tenant are still queued; the data may not
  be searchable yet). It errs toward `accepted`: another request's job of the same tenant counts.
- `GET /v1/admin/queue` (admin): `unfinished` and `dead` counts of the caller's tenant with
  `unfinished_kinds` / `dead_kinds` (job kind words only: never content or error text).
  `unfinished` is waiting plus leased; the queue trait does not separate them.
- The ask retries a lost head race inside `ko-chat` (`engine::retry`, 100 tries), not in the route:
  the retry wraps only the commit of the turn, after the model has answered, so a retry never
  repeats a model call, and every caller of the engine (HTTP, MCP, Slack) gets it.
- Tests: `tests/concurrent_writes.rs` (the `Gated` store loses or holds commits on demand).

## Coalescing on in the servers, queue that gives jobs back (spec 0111)

- `assemble` builds the runtime with `.with_ingest_coalescing(ingest_coalesce_from(get))`.
  `KO_INGEST_COALESCE`: 1 to 100, default `ko_worker::MAX_COALESCED_SOURCES` (20), 1 = off, anything
  else is a startup error. Both server binaries (`ko-server`, `ko-server-omnigraph`) go through
  `assemble`, so neither calls the builder itself. Only sources of equal scopes and labels share an
  extraction request (see `crates/worker/AGENTS.md`).
- On Postgres, `assemble` now uses `PgJobQueue` (in `config.rs`) as the queue. It gained `next_for`
  and `waiting_outside` (the tenant filter of spec 0075, copied from `SharedJobQueue`), `take_waiting`
  (payloads this build cannot read are never offered to `pick`), `abandon`, `heartbeat` and
  `heartbeat_every`, all forwarded to `PgQueue`. `SharedJobQueue` (`shared_queue.rs`, outside spec
  0111's lane) was not changed and now lacks `take_waiting`/`abandon`/`heartbeat`: it must be made a
  thin alias of or delegate to `PgJobQueue`, or removed, by the lead; `tests/two_processes.rs` still
  builds it.
- `DEFAULT_JOB_LEASE` is 30 s (was 300): the runner renews the lease every 10 s. `KO_JOB_LEASE_SECS`
  (30 to 86400) keeps its range and no longer has to exceed the longest job.
- `tests/concurrent_writes.rs::forty_saves*`: 40 people save with the queue idle; the waiting jobs
  move to a `MemoryQueue` and to `PgJobQueue` over a real `PgQueue` (own schema `ko_w111_*`, needs
  `KO_TEST_DATABASE_URL`) under `with_ingest_coalescing`; 2 extraction requests, all claims readable.
  The jobs are moved because `tests/common`'s `FlakyQueue` does not forward `take_waiting` or
  `abandon` (not in this spec's lane).

## Interactive writes run again on a lost head race (spec 0114)

- `retry.rs`: `retrying(tries, || call)` runs a write again while it fails only with
  `HeadMoved` (any engine error, via `RuntimeError::is_head_moved`), yields between tries, and past
  the bound answers `503 write_busy` (retryable, `details.retry_after_seconds`), never `409
  head_moved`. `settled(result)` only maps a race still lost after the engine's own retries
  (chat: 100) to that 503. Total commits tried stay near `audit::LEDGER_TRIES`: where the engine
  below already tries `n` times the route's bound is `retry::outer(n)`.
- A route may be run again only if a `HeadMoved` means nothing was stored and the call reads and
  checks again what it depends on on every run. Per route:
  - `POST /v1/interviews` (`self_start`: one commit; a new id per run), `decline` / `approve` /
    `reject` (one commit; the caller's right, the interviewee and the status are checked again on
    the new head, so an interview someone else already decided is refused, not decided twice),
    `POST /v1/interviews/{id}/complete` and `/retry` (idempotent: the finish flag is set once,
    the interviewee and status are checked on every run), `POST /v1/files` (one commit; the
    bytes put in the vault are dropped when it fails; places, rights, labels and the duplicate
    check are read again, so an identical upload that landed meanwhile makes this one a
    duplicate): `retrying`.
  - `POST /v1/interviews/{id}/start` (`interviews::start_retrying`): `Sessions::start` asks the
    model, commits `Active` + first message, then commits the proposed questions as asked. A
    lost race in the first commit stored nothing: run again (the model is asked again; the
    message that lost is dropped). A lost race in the second leaves the interview `Active`:
    running `start` again would be `wrong_status`, so the stored first message is answered
    (`done` false, and the proposed questions stay `open`, not `asked`: a fix in `ko-interview`
    would retry that second commit and keep the model's message across tries).
  - `POST /v1/interviews/{id}/reply` and `/voice` (`interviews::reply_retrying`): the call stores
    the reply, then queues the work. Before the reply is stored a lost race is run again as a
    whole (interviewee, status, pause and a finish already asked for are checked again). After
    it, a reply with the same text that was not there before the first try is looked for in the
    transcript (read as the system, only to compare); if found only `retry_interview_work` is
    run again, so the reply is never stored twice. Past the bound with the reply stored the
    answer is `503 queue_busy` ("your reply was stored ... ask for POST .../retry"), a different
    code from `write_busy` because sending the reply again would duplicate it. Voice
    transcription is outside the loop (never repeated).
  - Chat routes (`POST /v1/threads`, rename, delete, share, unshare, dismiss, rating, memory,
    `save_capture`, `correct`): the engine already retries 100 times; `settled` turns what is
    left into `503 write_busy`.
- Kept as `409 head_moved` on purpose: `branch_post` (merge: the client's branches, 10 tries) and
  `put_clearances` / `custom.rs` (spec 0114 leaves them). Not changed, still `409` after the
  engine's own tries: `resolve_conflict` (several writes), `propose_ontology`, file `share`,
  `labels`, `erase`, `perceptions`, attachments, Slack and MCP writes (`mcp.rs`), `admin`
  erasures and reindex.
- Tests: `tests/head_moved_retry.rs` (the `Lossy` store loses N races per commit message and
  yields before each commit).

## Tenant switch for local code mods (spec 0119, ADR 0015 "Decisions on local code mods", 2)

Source: `src/local_mods.rs`, tests `tests/local_mods.rs`.

- **A policy the client obeys, not enforcement.** The server stores the setting and tells the
  client; a modified or older client can ignore it, and no other route changes because of it.
  Responses say so (`enforcement: "client_policy"`, `note`). Never describe it as a guarantee.
- Routes: `GET /v1/admin/local-mods` (any signed-in member) -> `{"local_mods": "allowed"|"off",
  updated_by, updated_at, enforcement, note}`; `PUT` (admin, `Action::Admin`) body
  `{"local_mods": "allowed"|"off"}` (unknown fields and values are 400), same answer. `GET /v1/me`
  has `local_mods` too. `POST /v1/me/local-mods/loaded` (member) `{name, version, capabilities}`:
  `off` is `403 local_mods_off` plus an audit entry (who only, never the report text); `allowed` is
  201 `{recorded: true}` and an `AuditEntry` `local_mods.loaded`. `GET /v1/admin/local-mods/loaded`
  (admin) groups the reports of the caller's tenant by person, name, version and capabilities.
- Limits: name 1-64 chars (letters, digits, space, `.-_`, no leading or trailing space), version
  1-32 (letters, digits, `.-_+`), at most 32 capabilities of 1-64 chars (letters, digits, `.-_:`;
  no `/`, so no paths), no duplicates, unknown fields refused, body at most 1 MiB. Listing: at
  most 500 groups. A bad report stores nothing.
- Storage: one `LocalModsSetting` node (fixed id, label `internal`) in the tenant graph on `main`,
  read and written as the system principal with the caller as actor. A change writes the node and
  an `AuditEntry` `local_mods.set` (`detail.old`, `detail.new`) in one commit pinned to the head
  that was read, through `audit::commit_retrying`; commit message `audit: local_mods.set old= new=`.
  Setting the value it already has writes nothing. An unreadable stored value reads as `off`.
- The report check reads the setting once; a flip between the read and the write can store one
  report after `off` was set. The report is advisory data from the client either way.

## `ko-server` on the Postgres store (spec 0121, ADR 0016 "Decision changed")

All of it is in `src/main.rs` (the binary; `config.rs`/`serve.rs` are unchanged apart from comments, and
`lib.rs` exports nothing new). `tests/postgres_store.rs` includes `main.rs` with `#[path]` so the in-process
tests run the server's own `backend_from`, `ScrubbingStore` and `dev_bootstrap_shared`.

- **Variables.** `KO_STORE` = `memory` (unset or blank means this, for now) or `postgres`; any other value is
  a start error naming both. `postgres`: the store is `ko_store_pg::PgStore` on `KO_STORE_DATABASE_URL`, else
  `KO_DATABASE_URL`; neither is a start error, and `KO_DATABASE_URL` is required in any case (a registry or queue
  in memory would give every start a new tenant id and strand the graph). Group commit on; `migrate` at start.
  Errors and logs name the variable, never the URL. The start log has `store="postgres"` (no `/healthz` field:
  `routes.rs` is not this spec's). `Backend.persistent` is true: no vault configured means no vault (upload and
  erasure answer 501), as for Omnigraph; give `KO_VAULT_DIR` + `KO_MASTER_KEY` on a volume.
- **What assumed the graph dies with the process.** (1) `dev_bootstrap_in_memory` rebuilt an empty graph for a
  registered tenant: with Postgres `dev_bootstrap_shared` calls the strict `dev_bootstrap` (a registered tenant
  with no graph is an error, never papered over) and waits, bounded, for another process that is creating the
  tenant (slug taken, or `Provisioning`). A restart reuses tenant and admin (found by email): no duplicates.
  (2) The `KO_EXIT_WHEN_IDLE_SECONDS` refusal is for `memory` only; with Postgres everything the idle exit would
  lose is rebuilt (embedding index: `reindex_all` at every start) or durable (registry, queue, sessions,
  tickets, graphs). (3) The queue: `assemble` already puts it in Postgres with `KO_DATABASE_URL`; the start
  drain (`spawn_drain`'s first tick) runs jobs queued before a stop. (4) `TickScheduler`: every process serves
  every tenant, see the doc comment (a duplicate scheduled-skill run is possible; not fixed here).
  (5) `Runtime::repair` (worker) runs once per process per tenant: two processes starting together may queue the
  same uningested source twice (not fixed here: worker). Not changed: `reindex_all`, `served_tenants`.
- **`ScrubbingStore` forwards every `Store` method** (0134). A method left to the trait default still
  answers correctly but never reaches the inner store's own implementation: `nodes_by_prop` was left out
  and the server listed whole types (load run 0133). `tests/store_wrapper_forwards.rs` compares the trait
  with the wrapper and fails on a missing name. When `Store` gains a method, add it here.
- **Erasure.** `ScrubbingStore` wraps `PgStore` built `with_auto_scrub(false)`: `purge_history` rewrites the
  rows, then runs `scrub` itself, again after 0.5 s and 1 s if its report is not `complete`. Still incomplete: a
  `warn` with the counts and `Err(StoreError::Unsupported)`. `ko-graph` turns that into "pending" (nothing recorded
  as purged), the job completes (no failed attempt: three of those in under a second would dead-letter it), the
  erase response and `GET /v1/admin/erasures` say `pending`, and `purge_tick` queues the purge again every tick
  once the erasure is over an hour old; the retry rewrites 0 rows and finishes the scrub. A scrub that errors
  (lock timeout, database trouble) is returned as it is: the job fails and the queue retries it.
  Test: `an_erasure_stays_pending_while_a_snapshot_holds_the_text_and_finishes_after` (a real open snapshot).
- **Tests** (`tests/postgres_store.rs`, need `KO_TEST_DATABASE_URL`, each makes two schemas and drops them):
  restart (chat save, interview, upload; the upload's job runs after the start), two starts at once, erasure,
  and 16 writers on two real `ko-server` processes. `tests/common` gained `WorldOptions::{registry, queue,
  vault_given}` (a registry, queue and vault that outlive a world) and a zero job-retry wait.

## Queue questions on request paths (spec 0136)

- `work_state` (every chat and file save) calls `JobQueue::has_unfinished(tenant)`, never
  `unfinished()`. `PgJobQueue` and `SharedJobQueue` forward it; a wrapper that leaves it to the
  default lists every tenant's jobs. A backend error reads as "stored" (false), as before.

## Text index configuration (spec 0143)

- `KO_INDEX_DIR`: directory for the text index, one subdirectory per tenant, created if missing; unset or empty
  is in memory. `assemble` always attaches one (`Runtime::with_text_index`); `Assembled.text_index_on_disk` and
  the `text_index = "disk" | "memory"` field of the start-up log say which (never the path). Search at the head
  of `main` always goes through it. The test world (`tests/common`) has an in-memory one unless
  `WorldOptions.without_text_index`.

## The pass clock at every server drain (spec 0179)

- Every `ko_worker::Worker` the running server builds comes from `routes::server_worker`, which adds
  `with_pass_clock(monotonic_clock())` (spec 0170, ADR 0018: a due pack refresh goes first). That is the
  background drains in `serve.rs`, `settle` and `spawn_worker` in `routes.rs`, and the reindex drain in
  `config.rs`. Without the clock a request's drain leases a long queue at the `now` it started with and a
  refresh that fell due meanwhile waits for the pass to end (spike 0177: leased up to 53 s late).
- Never call `Worker::new` in `crates/api/src` anywhere else; add a site by calling `server_worker`.
  `tests/request_drain_clock.rs` fails on a second `Worker::new` in `src`, and on a constructor without
  the clock. It is a source check: the clock is real monotonic time, so a router test would need a sleep.
  Tests that fix the time build their own workers in `tests/` and are not affected.

## Files list filters (spec 0183, `files.rs`, `tests/files_filters.rs`)

- `GET /v1/files` takes, besides `placement`, `q`, `owner`, `cursor`, `limit`: `type` (comma-separated groups
  `pdf,documents,spreadsheets,images,audio,other`, any matches; a term with a `/` is still a media-type prefix, as the
  parameter always was), `since` (inclusive) and `until` (exclusive), RFC 3339, `status` (`ready` = text read,
  `reading` = pending, `failed`; a file with "no text found" is none of them), `sort` (`newest` default, `oldest`,
  `name` case-folded, `size` largest first). A bad value is a 400 with a plain message. The response has `total`:
  matches before paging, counted only over what the caller may read.
- Groups come from the detected media type, and from the extension only for `application/octet-stream`
  (`type_group`; the mock in `apps/ui/tests/mock-api.mjs` has the same table: change both).
- Cursors: default order keeps `<micros>_<id>`; the other orders are `oldest:<micros>_<id>`, `name:<hex of folded
  name>_<id>`, `size:<bytes>_<id>`. Every order ends on the id, so ties never repeat or skip. A cursor of another order
  is a 400. The date windows are computed by the client from the person's clock; the server never guesses a zone.
- Cost: `Files::list` reads and decodes every visible item of the tenant on every request (each page too); the
  filters, the sort and `total` are then made in memory over that list. Fine for thousands, linear in the tenant's
  files. Pushing it down needs `ItemFilter` (in `ko-files`) to carry groups, times, status and an order, and a
  store index by (tenant, uploaded_at / name / size) so a page reads only its own rows.

## Tenant rename (spec 0185)

- `PATCH /v1/tenant` `{"name"}` (`src/tenant_name.rs`): admin only (403 otherwise); 200
  `{"slug","name"}`; a bad name (empty or blank, missing, over 100 characters, a control
  character) is 422 `invalid_name`; a body that is not JSON or has a non-string name is 400.
  The slug and id never change. One audit entry `tenant_rename` (tenant id only, no name).
  The rule lives in `ko_control::validate_tenant_name`; registries implement `set_name`.
- `/v1/me` reads the name from the registry on every request (`Authed` calls `Runtime::tenant`),
  so there is no cache here: another process on the same registry (`PgRegistry`) shows a rename
  on its next request. A `FileRegistry` is one process only.
- Start-up: `KO_DEV_TENANT_NAME` set (not blank) and different from an existing dev tenant's
  name renames it and logs one line; unset or blank changes nothing; a refused name is logged
  and the server starts with the old one (`rename_to_configured` in `src/serve.rs`).

## An erased person cannot save; an erased source answers plainly (spec 0189)

- **Codes.** `403 person_erased` (the caller is a person `erase_person` erased) and `409 source_erased`
  (a write that derives from, or seals under, an erased source: `GraphError::is_source_erased`,
  also `FilesError::Vault(Shredded)` and `RuntimeError::Vault(Shredded)`). Both are in `error.rs::graph`
  (and so reach every route through `InterviewError`, `ChatError`, `FilesError`, `SkillError`,
  `ConflictError`, `AnswerError` and `RuntimeError`), fixed text, no ids. A retry never helps either.
- **Early answer.** `Authed::refuse_if_erased()` is the first line of the routes that save for the
  caller: `POST /v1/interviews`, `.../start`, `.../reply`, `.../voice`; `POST /v1/threads/{id}/ask`,
  `/v1/captures/{id}/save`, `/v1/turns/{id}/corrections`, `POST /v1/memory`; `POST /v1/files` (before a
  byte of the body), `.../perceptions`, the attachments of interviews and conflict evidence; MCP
  `propose_claim` and `attach_file`. One marker read per such request. It is the early answer, not the
  guarantee: a source authored by the person is refused again by the graph at commit (the same 403), so
  a request that passed the check and lost the race to the erase is refused too (test
  `a_save_that_loses_the_race_to_the_erase_is_refused_by_the_graph`). Not checked: reads, `/v1/ask`
  (stores nothing), ratings, thread rename/delete/share, memory edit/delete, `PUT` of skills, Slack,
  connector sync, admin routes. Add a call when a route starts storing something for the person.
- **`source_erased` on a route.** A route never cites an existing source, so it only meets this when its
  commit races an erase of a source it reads, or reuses a source id; the mapping is tested through every
  wrapper (`the_two_refusals_map_through_every_engine_error`). Jobs (the inline worker) finish
  quietly on it (0187) and answer nothing.
- **Sign-in.** Before 0189 an erased person (still in the directory) signed in and got a session with
  full read access. `/auth/callback` now refuses with `/?signin_error=person_erased` and opens no
  session (`apps/ui/src/state/session.ts` has no text for that code yet: it shows the generic one).
  A session or bearer token that already exists keeps reading and is refused every save above; it is
  not revoked. Restoring (`Graph::restore_person`, system only, no route) lets the person sign in again.
- Tests: `tests/erased_person.rs`.

## An erased person's credentials stop working (spec 0196)

- **The gate.** `Authed::from_request_parts` (`auth.rs`) calls `check_standing` after it knows the tenant:
  ONE `Store::get_node` of the person's marker on `main` (`Graph::person_standing`), no cache, on every
  authenticated request of every route family (REST, SSE, MCP, voice, file bytes, dev routes: `DevAuthed` wraps
  it and answers 404). Erased is `403 person_erased`, reads included. A store failure is a 500 (fails closed).
  An `Authed` made by hand must call `check_standing` too (the download ticket in `files.rs` does).
  `refuse_if_erased` stays as the early answer (one more read, only on save routes).
- **Across processes.** The marker is read from the shared store on each request, so another process
  refuses the person on their next request: nothing to expire or invalidate. A request already past the gate
  when the marker commits finishes (its saves are refused by the graph at commit). Cost: 1 point read a request.
- **Revoked at erase** (`Authenticator::revoke`, called by `POST /v1/people/{id}/erase` after the erase): browser
  sessions of the person in this process's `SessionStore`, bearer tokens in this process's `DevTokens` (not the
  break-glass one). **Covered only by the gate:** sessions in another process's memory store (a shared
  `PgSessions` is revoked by the same call), static tokens of another process, download tickets (60 s, one use;
  the ticket path calls the gate), SCIM tokens (they act for the IdP, not for a person), Slack (the user
  mapping refuses an erased person).
- **Break glass.** `DevTokens::insert_break_glass` (`serve.rs` uses it for `KO_DEV_TOKEN`): the erase route
  refuses its identity with `409 break_glass_identity`, `revoke` leaves the token, and `dev_bootstrap` lifts a
  marker on it at start. It is not exempt from the gate: erased by another route it is refused until restored.
- **Restore.** `Graph::restore_person` replaces the marker with a `PersonRestored` node (`restored_at_ms`).
  A session created before it is refused with 401 on every process (`Session.created_at < restored_at`, both
  from the server clock; a process whose clock is behind refuses a session created in the gap). A bearer token
  has no issue time: one not revoked (another process's static token) works again after a restore.
- Tests: `tests/erased_sessions.rs` (memory, and Postgres with `KO_TEST_DATABASE_URL`).

## Re-check of saved statements (spec 0199)

- `src/recheck.rs`, admin only. The POST is audited (`conflict_recheck_start`); the GET writes nothing (no
  audit entry, no commit: a page polls it). `POST /v1/conflicts/recheck {"max_model_calls"?: n, "full"?: bool}` answers 202 `{pass, status, statements_total,
  max_model_calls, resumed}`, or 409 `recheck_running` (`details.pass`) when one runs; 400 for 0, over
  100,000, or unknown fields; 429 when the tenant's quota is spent. `GET` answers `{status, pass,
  statements_checked, statements_total, model_calls, max_model_calls, conflicts_found,
  contradictions_found, full, statements_unchecked, started_at, finished_at}`; status `idle` has nulls and
  zeros. A pass covers only what is new since the last one and what it did not reach; `full` covers everything.
- Default ceiling: 500 calls, or when `KO_QUOTA_TOKENS_PER_DAY` is set, tokens left today / 1,500 (1..=500).
- `conflicts_found` is conflicts opened by the pass; `contradictions_found` counts the pairs recorded.
- Tests: `tests/recheck.rs` (memory queue; the Postgres-queue test runs with `KO_TEST_DATABASE_URL`).

## The conflicts list is cheap (spec 0201)

- `GET /v1/conflicts` (`routes.rs::list_conflicts`, `views.rs`, `files.rs::conflicts_evidence_json`) reads in
  bulk: one listing of the conflicts, one `View::nodes` for the claims of the whole page, one
  `Store::edges_to_ever` (system read, `attached_to`) that names the conflicts a file was ever attached to.
  Only those are read for evidence (`conflict_evidence_json`, as before, eight at a time); the rest get the
  empty evidence of their sides without a read. A store answering `Unsupported` gets every conflict read.
  The edge type `"attached_to"` is `ko-files`' private word: the evidence tests fail if the two differ.
- Parameters: `limit` (1..=200, default 50; 0 or not a number is 400, a larger number is capped), `cursor`
  (the previous page's `next_cursor`, opaque; a bad one is 400), `count=1` (`{ "open": n }`, the open and
  in-review conflicts the caller may read, no sides, no files; ignores `include`), `include=closed` as before.
  A page is a slice of the unpaged order (`opened_at`, then id); `next_cursor` is present only when more
  follow. Without parameters the body is the first 50 and has the old shape.
- Access is unchanged: conflicts, sides and files go through the caller's `View` and `Files::attachments`.
- `tests/conflicts_list_cost.rs` counts store calls (a wrapper that forwards every `Store` method). The
  golden texts in it were recorded from the one-read-per-side list. `the_whole_cost_is_constant` is
  `#[ignore]`d until `ko-graph`'s `View::nodes` checks claims for an erasure together (each claim read costs
  two store calls otherwise); run it with `--ignored`.

## Vault documents and versions (spec 0205, ADR 0021, `files.rs`, `tests/files_documents.rs`)

- `POST /v1/files/documents` {name, kind: markdown|table|chart, text, placement/labels as upload, origin?
  {thread, message}} -> 201 item. `PUT /v1/files/{id}/text` {text, base_version, note?} -> item + `work`.
  Bodies up to 16 MiB (`DocJson`; other routes keep 1 MiB).
- `GET /v1/files/{id}/versions` -> rows `{n, author, author_name, at, note, size, current}` newest first, from one
  node read (no version text). `GET .../versions/{n}` adds `text`. `POST .../versions/{n}/restore` makes a new version.
- `GET /v1/files/{id}` and `/text` gain `kind`, `version`, `editable`, `origin` (origin only if the viewer can read the thread).
- Errors: 409 `version_conflict` (`current` at top level and in `details`), 409 `not_ready`, 422 `not_editable`
  (binary uploads), `invalid_chart`, `note_too_long`, `unknown_origin`, 404 unknown version, 410 `version_gone`.
- Rights: owner or admin (no team-edit right exists); `LabelNotHeld` applies. Saves audit `create_document`,
  `save_document`, `restore_version`; a save enqueues `Job::Settle` per erased commit and `Job::Ingest` for the new text
  (not for personal or thread items).
- `/var/tmp/0205.patch` (not applied) hooks person erasure in `admin.rs`; its test is `#[ignore]`d.
- Documents by origin and list fields (spec 0211, `tests/files_origin.rs`): `GET /v1/files?origin_thread=<thread id>`
  lists the items made from that thread, with every other filter, the order and the cursor working as before (an empty
  value is no filter, a malformed id is 400). A caller who cannot read the thread gets `{items: [], total: 0}`, the same
  body as for a thread nothing was made from. Every row of `GET /v1/files` now carries `kind`, `version`, `editable`
  and `origin` (`{thread, message}` or `null`, only for a thread the caller reads), the same values as
  `GET /v1/files/{id}`; they come from `ko-files` (`FileHit::doc`), not from a read per row.
- `version` of a create, a save and a restore is the number that call made (`Saved::version`), not a re-read of the item
  (a second save landing between the two would otherwise be reported as this one). Every route answers it; a 409 carries
  `current`.
- The scripted server (`examples/ko-server-scripted.rs`, `examples/ko-server-scripted/blocks.rs`): seven trigger
  questions about an invented company, Northwind, are answered with blocks over statements it saves; the header of the
  example lists them. The statements avoid the first three letters of any word of the other scripted questions (the
  default model keeps a statement that shares them: "month", "payment", "Starter" once did), and
  `tests/files_origin.rs` asks every old question with and without them. Add a scripted question with words of its own and
  extend that list.

## Sign-in by link, members and admins (spec 0208, ADR 0022)

- Routes. `src/magic.rs`: `POST /auth/magic/start {email}` (always 202 `{"status":"check_your_email"}` for a well-formed
  address, 400 for a malformed one, 429 `rate_limited` per client address (10 a minute); sends the mail from a background
  task and never answers sooner than `SignIn::with_start_floor`, default 250 ms; the same lookup runs for known and unknown
  addresses), `GET /auth/magic/verify?token=` (never signs in: 302 to `/?magic=<token>`, or `/?signin_error=link_invalid`;
  `Referrer-Policy: no-referrer`, `no-store`), `POST /auth/magic/finish {token}` (CSRF headers like any cookie request;
  200 `{"redirect":"/"}` plus the `ko_session` cookie; 410 `link_invalid` for a used, expired, unknown or malformed token, all
  the same body; 403 `deactivated` or `person_erased` after the token was spent). `GET /auth/config` has `magic_link: true`
  only when mail is on (the key is absent otherwise: `tests/auth.rs` pins the exact body).
- `src/members.rs` (all admin only, audited by id): `GET /v1/members` -> `{members:[{id,name,email,admin,active,
  last_sign_in,invited_by,pending}], scim_managed, magic_link}`; `POST /v1/members {email,name?,admin?,send_link?}` -> 201
  `{member, link_sent}`; `PATCH /v1/members/{id} {admin?,active?,name?}` -> the member row; `POST
  /v1/members/{id}/signin-link` -> 201 `{url, expires_at, expires_in_seconds}` (30 minutes, works without mail; `url` is
  a path when `KO_PUBLIC_URL` is unset). Errors: 409 `last_admin`, `break_glass_identity`, `scim_managed`, `already_member`,
  `email_in_use`, `member_inactive`; 429 `too_many_links`; 404 for an unknown or erased person.
- Representation. A member is a `Person` with an email; admin is the `admin` role (`HAS_ROLE`), nothing else. Who invited,
  when and the last sign-in live in the person's internal `ScimUser` node (`directory.rs::Extra`). "Counted" admins (the
  last-admin rule) are active, not erased and not break-glass (`Authenticator::is_break_glass`) holders of the role,
  email or not. SCIM-managed (a SCIM token exists): adding, renaming, activating and deactivating are refused, and so is
  removing an admin role a SCIM group granted.
- `POST /v1/people/{id}/erase` is now `members::erase_person`: the last admin is refused (409), then `admin::erase_person`
  runs, then the person's pending links are deleted and their email is blanked in a commit with an `ErasureMark` (purge
  queued). Response gains `email_removed`, `signin_links_revoked`.
- Tokens live in the session store's `magic_tokens()` (Postgres with `KO_DATABASE_URL`, via `config.rs::SessionsWithLinks`),
  else in memory. `SignIn::with_mailer`, `with_magic_tokens`, `with_start_floor`; `from_lookup` reads `KO_MAIL_PROVIDER`
  (`resend`), `KO_MAIL_API_KEY`, `KO_MAIL_FROM`, `KO_PUBLIC_URL` (required with mail). `SignIn::flush_mail()` waits for
  background mail (tests, shutdown).
- First admin: `KO_BOOTSTRAP_ADMIN_EMAIL`, read by `serve_with` (`members::bootstrap_admin`, also public) for the
  `KO_DEV_TENANT` workspace (default `dev`); idempotent, never logged.
- Never log or return in an error: tokens, hashes, links, addresses, keys (`tests/magic_links.rs` scans the logs).
  Deactivation ends sessions through `Authenticator::revoke` (every process with Postgres sessions) and deletes the
  person's pending links; there is no per-request deactivation gate (erasure has one).
- Tests: `tests/magic_links.rs` (incl. two processes on Postgres), `tests/members.rs`.

## Shared entries and a second workspace (specs 0235 and 0236, ADR 0025)

- `src/entries.rs`: `/v1/entries*`, the contract in spec 0235 (another product builds against it: add,
  never rename). A personal token opens these and `/mcp` only (`auth::opens_to_personal_tokens`).
- The 409s about an entry's own state carry `current`, the whole entry. Writes work the queue in the
  background (`spawn_worker`), so a test that looks at follow-up work must drain until the queue is
  empty (`Rig::drain` in `tests/entries.rs`).
- `src/workspace.rs`: `KO_WORKSPACE_ADMIN_EMAIL` makes a second workspace at start, beside the start
  and never stopping it. One address, one workspace: do not relax this without sessions that know how
  the person proved their address (ADR 0025 point 7).
