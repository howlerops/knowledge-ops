# 0220 (code): dev requests work end to end, and the shared contract for 0220 to 0223

- **Wave:** 116
- **Crates:** `ko-api`, `ko-control-pg`; `apps/ui`; `.github/workflows`, `scripts/dev`
- **Depends on:** 0097, 0099, 0100, 0101
- **Plan reference:** `docs/adr/0015-dev-access-and-editing-the-running-app.md` (layer 3);
  `/mnt/project-files/knowledge-ops/dev-experience-2026-12-14/findings-and-design.md`, "Shape it",
  step 1 (gaps 1, 2, 3, 4, 10, 13, 14)

## Goal

A change request filed in the app survives the Machine sleeping, is built by the workflow, and
the app hears back at every step: started, built, refused, failed. The draft pull request gets
CI when the owner adds a GitHub App, and says plainly why it does not when there is none. Runs
are bounded: one or a few at a time, a monthly number per person and for everyone, and a turn
limit for the agent. A request made by a non-engineer may change only the app's screens
(`apps/ui/**`) unless an engineer allows more. The panel speaks plain words. The workflow file is
checked against GitHub's rules so a file GitHub rejects cannot land again.

This spec also holds the **shared contract** (section "Shared contract") that 0221, 0222 and 0223
build on. Two workers build in parallel: the **server worker** and the **UI worker**. Each rule
below is tagged **[server]** or **[ui]** for who builds it. Where a rule needs both, both tags appear.

## Files you own

**Server worker** (for 0220 to 0223):
`crates/api/src/dev.rs`, `crates/api/src/dev/**` (new files allowed),
`crates/api/src/config.rs` (`dev_from` and the dev wiring in `assemble` only),
`crates/api/src/routes.rs` (the dev fields of `GET /v1/me` only),
`crates/api/src/lib.rs` (additive re-exports only),
`crates/api/src/serve.rs` and `crates/api/src/signin.rs` (only to hand the sign-in mailer, the public
URL and the environment chat model to `DevSettings`; one wiring change each, if `config.rs` cannot reach them),
`crates/api/Cargo.toml` (0222: the `zip` dependency only), `crates/api/tests/dev_*.rs` (existing and new),
`crates/api/AGENTS.md` (the dev section),
`crates/control-pg/src/dev.rs` (new), `crates/control-pg/src/lib.rs` and `src/migrate.rs` (append only),
`crates/control-pg/migrations/0008_*.sql` to `0011_*.sql` (new), `crates/control-pg/tests/dev_*.rs` (new),
`crates/control-pg/AGENTS.md` (a dev section),
`.github/workflows/dev-request.yml`, `.github/workflows/dev-request-closed.yml` (new, 0222),
`scripts/dev/**`, `docs/DEV-REQUESTS.md`.

**UI worker** (for 0220 to 0223):
`apps/ui/src/screens/DevPanel.tsx`, `apps/ui/src/screens/Dev*.tsx` (new), `apps/ui/src/state/dev.ts`,
`apps/ui/src/api/types.ts` and `apps/ui/src/api/client.ts` (additive: the dev types and calls only),
`apps/ui/src/shell/Chrome.tsx` (0222: the unread badge on the three "Dev panel" buttons only),
`apps/ui/tests/dev.test.mjs` (new), `apps/ui/tests/mock-dev.mjs` (new: the dev routes of the mock),
`apps/ui/tests/mock-custom.mjs` (its dev part only: `devState` and the `/v1/dev/` branch, which hand
over to `mock-dev.mjs`), `apps/ui/tests/mock-api.mjs` (the dev fields of `/v1/me` only),
`apps/ui/tests/run.mjs` (add `dev.test.mjs` to the list only), and in `apps/ui/tests/ui.test.mjs` the
five `ui_dev_*` tests only: their expected words, and the fields of the filed body once 0221 adds
`kind`, change to this contract; every behaviour they check stays checked. In the mock, Dan
(`dan-token`) stays the dev person and is an engineer; the UI worker adds one shaper (`sam-token`,
person `person-sam`) and one operator without a role (`otto-token`), with example.com addresses.

Neither worker edits the other's files. A change the contract does not cover is reported, not made.

## Shared contract

Everything in this section is additive to what 0097 and 0100 built. Existing routes, fields and
refusals keep working unless a rule here says otherwise. Field names are exact. `string` times are
RFC 3339 UTC. "404" for a person without the right access is the same body as an unknown path
(`{"error": "not found", "code": "not_found"}`). Every error body is the existing shape
`{"error": <message>, "code": <code>, "details"?: {...}}`.

### C1. Who may call what

| Caller | How it is known | May call |
|---|---|---|
| **Shaper** (0223) | listed in the dev access table with role `shaper` | person routes on their own requests |
| **Engineer** | listed in `KO_DEV_ACCESS` (always an engineer), or in the table with role `engineer` | person routes on their own requests, plus `scope=all`, other people's requests read only, and `lane` on any request |
| **Operator** (0223) | listed in the new `KO_DEV_OPERATORS` (same `tenant-slug:email` format); never from the table | the access routes (C9); being an operator grants no dev access by itself |
| **CI** | `X-KO-Signature` HMAC with `KO_DEV_CALLBACK_SECRET` (spec 0100) | the CI routes (C10); secret unset: these routes are 404 |

Until 0223 lands there is no table: everyone in `KO_DEV_ACCESS` is an engineer and nobody is a shaper.

### C2. Request status values and the UI's words

Server statuses (`RequestStatus`, serialised lowercase): the existing `queued`, `dispatched`,
`failed`, `cancelled`, `opened`, `check_failed`, `refused`, plus `shaping` and `planned` (0221),
`in_review`, `merged` and `closed` (0222).

The UI shows these words and never the status code, a branch name or "CI" **[ui]**:

| status | when | Words (chip) | Tone |
|---|---|---|---|
| `shaping` | `shape.state` is `thinking` | Checking your request | neutral |
| `shaping` | `shape.state` is `questions` | Needs your answer | accent |
| `shaping` | `shape.state` is `failed` | Could not check it | warn |
| `planned` | | Plan ready for you | accent |
| `queued` | `waiting` is `slot` | Waiting its turn | neutral |
| `queued` | `waiting` is `not_configured` | Saved, not started | neutral |
| `queued` | otherwise | Starting soon | neutral |
| `dispatched` | | Building | accent |
| `opened` | `handoff` is `asked` | Handing to an engineer | accent |
| `opened` | otherwise | Ready to try | accent |
| `check_failed` | | Built with problems | warn |
| `refused` | | Not built | warn |
| `failed` | | Something went wrong | warn |
| `cancelled` | | Cancelled | neutral |
| `in_review` | | With an engineer | accent |
| `merged` | | Shipped | accent |
| `closed` | | Not shipped | neutral |

An unknown status (a newer server) shows "Updated" in neutral.

The five-step timeline (0222, **[ui]**) is derived from the status alone: Planned, Building, Ready
to try, With an engineer, Shipped. `shaping`/`planned`: Planned is current. `queued`/`dispatched`:
Planned done, Building current. `opened`: Ready to try current. `check_failed`: Ready to try current
with a problem mark. `refused`/`failed`: Building has the problem mark. `in_review`: With an engineer
current. `merged`: all done. `closed`: With an engineer has the problem mark. `cancelled`: no
timeline.

### C3. Reasons are plain sentences [server]

`reason` is fixed text written by the server, shown as is by the UI. Codes from the workflow map to:

| Code | Text |
|---|---|
| `invalid_request` | The build could not read the request. Try sending it again. |
| `not_configured` | Building is not set up yet. An engineer needs to finish the setup. |
| `agent_failed` | The assistant stopped before it finished. Try asking again, with more detail. |
| `no_changes` | Nothing was changed. The request may need more detail. |
| `patch_refused` | The change touched files it may not change, so it was not used. |
| `outside_lane` | The change went beyond the app's screens. An engineer can allow that. |
| `patch_does_not_apply` | The change no longer fits the latest app. Try asking again. |
| `push_failed` | The change could not be saved to its branch. An engineer needs to look. |
| `pull_request_failed` | The change was saved but could not be put up for review. An engineer needs to look. |
| `branch_changed` | Someone changed this request's branch meanwhile. Try asking again. (0222) |
| `ready_failed` | It could not be handed to an engineer. Try again. (0222) |

Server-made reasons: a dispatch that failed: "The build could not be started. An engineer needs to
check the setup." (the HTTP status stays in the ledger detail only); a build with no word for
`KO_DEV_RUN_STALE_MINUTES`: "We lost track of this build. Try asking again." (code `lost` in the
ledger). The text never holds a URL, a token, a response body or request text.

### C4. The request object

`GET /v1/dev/requests/{id}` and each row of the list. Existing fields unchanged; new ones marked
with the spec that adds them. TypeScript, for `apps/ui/src/api/types.ts`:

```ts
export type DevStatus =
  | "queued" | "dispatched" | "failed" | "cancelled" | "opened" | "check_failed" | "refused"
  | "shaping" | "planned"                      // 0221
  | "in_review" | "merged" | "closed";         // 0222

export type DevLane = "ui" | "wide";           // 0220
export type DevKind = "words" | "looks" | "broken" | "idea"; // 0221

export interface DevRequest {
  id: string; status: DevStatus; title: string; description: string; route: string | null;
  has_screenshot: boolean; reason: string | null; branch: string | null;
  pull_request_url: string | null; canary_id: string | null; created_at: string; updated_at: string;
  // 0220
  lane: DevLane;                               // "ui" unless an engineer widened it
  iteration: number;                           // 1 for the first build; +1 per "Ask for a change" (0222)
  waiting: "slot" | "not_configured" | null;   // only while status is "queued"
  run_url: string | null;                      // https://github.com/<KO_DEV_REPO>/actions/runs/<n>, rebuilt by the server
  ci: "will_run" | "needs_a_push" | null;      // whether CI starts by itself on the pull request
  mine: boolean;                               // filed by the caller
  requested_by: { tenant_slug: string; name: string }; // name: display name at filing, else "Someone"
  // 0221
  kind: DevKind | null;
  pointed: DevPointed | null;
  shape: DevShape | null;                      // null for a request filed before 0221
  // 0222
  handoff: "asked" | null;                     // "Looks good" pressed, pull request not yet out of draft
  screenshots: { iteration: number; before: boolean; after: boolean } | null;
  events?: DevEvent[];                         // only in GET /v1/dev/requests/{id}, oldest first
}
```

A shaper's view never contains another person's request. The UI shows `pull_request_url` and
`run_url` only to an engineer ("Open on GitHub"); a shaper never sees a branch, a pull request or a
run link **[ui]**. The server sends them to both **[server]**.

### C5. Budget, caps and lanes (0220)

```ts
export interface DevBudget {
  runs_used: number;      // this person's builds this calendar month (UTC), including approved ones still waiting
  runs_limit: number;     // their limit: the table's monthly_runs (0223), else KO_DEV_RUNS_PER_PERSON_MONTH; 0 blocks
  everyone_used: number;  // all builds this month
  everyone_limit: number; // KO_DEV_RUNS_PER_MONTH; 0 blocks
  running: number;        // builds running now (status dispatched, not lost)
  max_running: number;    // KO_DEV_MAX_RUNNING
  resets_at: string;      // first instant of next month, UTC
  shapes_today: number;   // 0221: assistant checks today (UTC) by this person
  shapes_limit: number;   // 0221: KO_DEV_SHAPES_PER_PERSON_DAY
}
```

A **build** (a "run") is one dispatch of the workflow with `action` `build` or `revise`. It is
counted when the request is approved or a change is asked for (0221/0222; in 0220, when it is
filed) and given back when it is cancelled before it started or its dispatch failed. `action`
`ready` (0222) and assistant checks are not builds.

### C6. Routes

Person routes need dev access (C1); anyone else gets 404. "Own" means filed by the caller; an
engineer may also read others' requests where the table says so.

| # | Method and path | Spec | Who | Body | Answer |
|---|---|---|---|---|---|
| R1 | `POST /v1/dev/requests` | 0097, 0220, 0221 | shaper, engineer | `DevRequestInput` | 201 `DevFiled` |
| R2 | `GET /v1/dev/requests?scope=mine\|all` | 0097, 0220 | `all`: engineer only (a shaper asking `all` gets `mine`) | | 200 `{ requests: DevRequest[], budget: DevBudget }`, newest first, at most 100 |
| R3 | `GET /v1/dev/requests/{id}` | 0097, 0222 | own; engineer: any | | 200 `DevRequest` with `events` |
| R4 | `PATCH /v1/dev/requests/{id}` | 0221 | own | `{ title?, description?, kind?, pointed? }` | 200 `DevRequest` (shaping starts again) |
| R5 | `POST /v1/dev/requests/{id}/shape` | 0221 | own | `{}` | 202 `DevRequest` (`shape.state` `thinking`) |
| R6 | `POST /v1/dev/requests/{id}/answers` | 0221 | own | `{ answers: { id: string; answer: string }[] }` | 202 `DevRequest` |
| R7 | `POST /v1/dev/requests/{id}/approve` | 0221 | own | `{ plan?: DevPlanInput }` | 200 `DevFiled` |
| R8 | `POST /v1/dev/requests/{id}/cancel` | 0097, 0221 | own | `{}` | 200 `DevRequest` |
| R9 | `POST /v1/dev/requests/{id}/lane` | 0220 | engineer, any request | `{ lane: "ui" \| "wide" }` | 200 `DevRequest` |
| R10 | `POST /v1/dev/requests/{id}/revise` | 0222 | own | `{ message: string }` | 200 `DevFiled` |
| R11 | `POST /v1/dev/requests/{id}/looks-good` | 0222 | own | `{}` | 200 `DevRequest` |
| R12 | `GET /v1/dev/requests/{id}/screenshots/{before\|after}` | 0222 | own; engineer: any | | 200 `image/png`, `Cache-Control: private, no-store` |
| R13 | `POST /v1/dev/canary`, `DELETE /v1/dev/canary` | 0100 | own canary | unchanged | unchanged |
| R14 | `GET /v1/dev/notifications` | 0222 | dev access | | 200 `{ unread: number, items: DevNotification[] }`, newest first, at most 50 |
| R15 | `POST /v1/dev/notifications/read` | 0222 | dev access | `{ ids: string[] }` or `{ all: true }` | 200 `{ unread: number }` |
| R16 | `GET /v1/dev/access` | 0223 | operator | | 200 `DevAccessList` |
| R17 | `POST /v1/dev/access` | 0223 | operator | `DevAccessInput` | 201 `DevAccessEntry` |
| R18 | `PATCH /v1/dev/access/{entry_id}` | 0223 | operator | `{ role?, monthly_runs? }` | 200 `DevAccessEntry` |
| R19 | `DELETE /v1/dev/access/{entry_id}` | 0223 | operator | | 200 `{ removed: true }` |
| R20 | `GET /v1/dev/access/audit?limit=n` | 0223 | operator | | 200 `{ changes: DevAccessChange[] }`, newest first, `limit` 1 to 200, default 50 |
| R21 | `POST /v1/dev/requests/{id}/result` | 0100, 0220, 0222 | CI | `DevResult` (C10) | 200 `{ id, status, changed: boolean, stale?: true }` |
| R22 | `PUT /v1/dev/requests/{id}/canary/{canary_id}` | 0222 | CI | zip of the UI bundle | 201 `{ canary_id }` (200 if already stored) |
| R23 | `PUT /v1/dev/requests/{id}/iterations/{n}/screenshots/{before\|after}` | 0222 | CI | PNG bytes | 200 `{ stored: true }` |

`GET /v1/me` gains (0220 to 0223) **[server]**: `dev_role: "shaper" | "engineer" | null`,
`dev_operator: boolean`, `dev_unread: number` (0 before 0222). `dev_access` stays and is true for both
roles. The UI shows the dev button when `dev_access || dev_operator` **[ui]**.

```ts
export interface DevRequestInput {
  title: string; description: string; route?: string; screenshot_png_base64?: string;
  kind?: DevKind;          // 0221
  pointed?: DevPointed;    // 0221
}
export interface DevFiled {
  id: string; status: DevStatus;
  dispatch: "dispatched" | "failed" | "not_configured" | "waiting" | "not_yet"; // "waiting" 0220, "not_yet" 0221
  reason?: string; message?: string;
  request: DevRequest;     // 0220
}
```

Error codes, all routes (new ones bold):

| HTTP | code | When |
|---|---|---|
| 400 | `bad_request` | body is not JSON of the declared shape (unknown fields are refused) |
| 401 | `invalid_signature` | CI routes: missing, bad or stale signature (one answer for all) |
| 404 | `not_found` | no access, not yours, unknown id, method not offered |
| 409 | `not_cancellable` | cancel in a state that cannot be cancelled (existing) |
| 409 | **`wrong_state`** | any other action in a state that does not allow it; `details: { status }` |
| 409 | **`needs_engineer`** | approve or revise when the plan says `outside_ui` and the lane is `ui` (0221) |
| 409 | **`not_configured`** | looks-good with no dispatcher (0222) |
| 409 | **`already_listed`** | access entry exists (0223) |
| 409 | `canary_taken`, `already_reported` | existing CI refusals |
| 413 | `payload_too_large` | body over the route's limit |
| 422 | `invalid_request` | a field is out of bounds; message names the field, never its value |
| 422 | `invalid_result` | CI routes: a result, bundle or screenshot that does not validate |
| 422 | **`unknown_workspace`** | access entry for a tenant slug that does not exist (0223) |
| 429 | `rate_limited` | more than 20 filings an hour (existing); `details: { retry_after_seconds }` |
| 429 | **`run_budget_spent`** | approve/revise (0220: file) over a monthly cap; `details: { scope: "person" \| "everyone", resets_at }` |
| 429 | **`shape_limit`** | more assistant checks today than allowed; `details: { resets_at }` (0221) |
| 507 | **`no_room`** | R22: storing the bundle would leave less than the volume's reserve (0222) |

### C7. Shape step objects (0221)

```ts
export interface DevPointed {
  route: string;                       // <= 512 chars
  label: string | null;                // accessibility label, <= 200
  role: string | null;                 // accessibility role, <= 40
  component: string | null;            // component name if the app can tell, <= 120
  text: string | null;                 // visible text of the element, <= 200
  viewport: { width: number; height: number }; // whole numbers 1..10000
  theme: "light" | "dark";
}
export type DevConfidence = "high" | "medium" | "low" | "not_checked";
export interface DevPlan {
  summary: string;                     // <= 300
  will_change: string[];               // 1..6 lines, each <= 200
  will_not_change: string[];           // 0..6 lines, each <= 200
  screens: string[];                   // 0..4, each <= 80
  outside_ui: boolean;                 // the assistant thinks code beyond apps/ui must change
  confidence: DevConfidence;
  confidence_why: string;              // <= 300
  edited: boolean;                     // the person changed the text
}
export type DevPlanInput = Pick<DevPlan, "summary" | "will_change" | "will_not_change" | "screens">;
export interface DevQuestion { id: "q1" | "q2" | "q3"; text: string; answer: string | null } // text <= 200, answer <= 1000
export interface DevShape {
  state: "thinking" | "questions" | "plan" | "failed";
  questions: DevQuestion[];            // 0..3
  plan: DevPlan | null;
  rounds: number;                      // assistant calls for this version of the request, at most 2
  error: string | null;                // plain sentence when state is "failed"
}
```

### C8. Preview, events and notifications (0222)

```ts
export type DevEventKind =
  | "filed" | "questions_asked" | "answered" | "plan_ready" | "plan_edited" | "approved"
  | "lane_widened" | "lane_narrowed" | "build_started" | "built" | "built_with_problems"
  | "not_built" | "failed" | "preview_ready" | "change_asked" | "looks_good"
  | "ready_for_review" | "shipped" | "not_shipped" | "cancelled";
export interface DevEvent {
  at: string; kind: DevEventKind; iteration: number;
  text: string | null;                 // only for "change_asked": the person's own message
}
export type DevNotificationKind = "ready_to_try" | "needs_you" | "shipped" | "not_shipped" | "ready_for_review";
export interface DevNotification {
  id: string;                          // "dn_" + 22 url-safe characters
  kind: DevNotificationKind; request_id: string;
  title: string;                       // the request's title
  at: string; read: boolean;
}
```

UI words for notification kinds **[ui]**: ready_to_try "Ready to try", needs_you "Needs you",
shipped "Shipped", not_shipped "Not shipped", ready_for_review "Ready for review".

### C9. Access list (0223)

```ts
export type DevRole = "shaper" | "engineer";
export interface DevAccessEntry {
  id: string;                          // "da_" + 22 url-safe characters; "env:<n>" for a server-settings entry
  tenant_slug: string; email: string; role: DevRole;
  monthly_runs: number | null;         // null: the default (KO_DEV_RUNS_PER_PERSON_MONTH); 0 blocks; max 1000
  runs_this_month: number;
  source: "app" | "server_settings";   // server_settings: from KO_DEV_ACCESS, read only, always "engineer"
  added_at: string | null; updated_at: string | null;
}
export interface DevAccessInput { tenant_slug: string; email: string; role: DevRole; monthly_runs?: number | null }
export interface DevAccessList {
  people: DevAccessEntry[];            // server settings first, then by tenant_slug, email
  default_monthly_runs: number;        // KO_DEV_RUNS_PER_PERSON_MONTH
  everyone_monthly_runs: number;       // KO_DEV_RUNS_PER_MONTH
  everyone_used: number;
}
export interface DevAccessChange {
  id: string; at: string;
  by: string;                          // the operator's email
  action: "added" | "changed" | "removed";
  tenant_slug: string; email: string;
  role_before: DevRole | null; role: DevRole | null;
  monthly_runs_before: number | null; monthly_runs: number | null;
}
```

### C10. What the workflow sends back

**Signing.** JSON callbacks (R21) keep spec 0100's form: `X-KO-Signature: t=<unix seconds>,v1=<hex>`,
`v1 = HMAC-SHA256(secret, "<t>." + body)`. Binary uploads (R22, R23) sign the method and path too,
because their body does not name the request: `v1 = HMAC-SHA256(secret, "<t>." + "PUT " + <path> + "." + body)`,
where `<path>` is the exact path, no host and no query. The server rebuilds `<path>` from the route
parameters it parsed, not from the raw URI. Same ten minute age and one minute skew.

Fixed vectors both sides test (secret `"s"` repeated 40 times, `t = 1000`):
- JSON, body `{}`: `v1 = df498cd3cfb8f137d6e03a7e90921a383f1ec6690804841eaf3400d551fb75e9`
- Upload, path `/v1/dev/requests/cr_AAAAAAAAAAAAAAAAAAAAAA/iterations/1/screenshots/after`, body the 8
  PNG magic bytes `89 50 4e 47 0d 0a 1a 0a`: `v1 = 2801ae5b0ed7b7d40529da16fcb66f5166f31d9a48a4a1cb932127a05f51c839`

**Body of R21** (`result.json`, `scripts/dev/write_result.py` and `scripts/dev/callback.py`; unknown
fields refused):

```ts
interface DevResult {
  request_id: string;
  outcome: "started" | "opened" | "check_failed" | "refused" | "failed"   // 0220
         | "ready_for_review" | "ready_failed" | "merged" | "closed";       // 0222
  iteration?: number;                  // 1..99; absent means 1
  branch: string | null;               // must be "dev/<request_id>"
  pull_request_url: string | null;     // must be on KO_DEV_REPO
  check: "passed" | "failed" | "not_run" | null;
  reason: string | null;               // a code from C3, only for refused, failed, ready_failed
  canary_id: string | null;            // 0222: must name a bundle already stored by R22
  run_url?: string | null;             // https://github.com/<KO_DEV_REPO>/actions/runs/<n>
  ci?: "will_run" | "needs_a_push" | null;
}
```

What the server does with each outcome **[server]**:

| outcome | accepted when the request is | becomes |
|---|---|---|
| `started` | `dispatched`, same iteration | `dispatched`, `run_url` set |
| `opened`, `check_failed`, `refused`, `failed` | `queued` or `dispatched`, same iteration | that status (existing rules for branch, link, check, reason) |
| same, with only `canary_id` new | `opened`/`check_failed`, same iteration, no canary yet | canary set (0100's late canary) |
| `ready_for_review` | `opened`/`check_failed` with `handoff` `asked`, or `in_review` | `in_review` |
| `ready_failed` | `opened`/`check_failed` with `handoff` `asked` | `handoff` null, `reason` set |
| `merged` | `opened`, `check_failed`, `in_review`, `cancelled` | `merged` |
| `closed` | any status but `merged` | `closed` |

A body for an **older iteration** than the request's is answered 200 `{ id, status, changed: false,
stale: true }` and changes nothing. An identical replay is `changed: false`. Anything else that does
not fit is 409 `already_reported`. `cancelled` takes nothing but `merged` and `closed`.

**Dispatch inputs** (the server sends; all strings; GitHub allows at most 10 inputs and this is 10):
`request_id`, `title`, `description`, `route` (existing), `action` (`build` | `revise` | `ready`),
`lane` (`ui` | `wide`), `iteration` (`1` to `99`), `plan` (the approved plan as plain text, at most
6000 characters, empty before 0221), `follow_up` (0222: the person's message for `revise`, at most
4000, else empty), `pointed` (0221: one plain line describing what was pointed at, at most 1000, else
empty).

### C11. Settings the owner adds later, and what they cost

Nothing here is set by this wave. Without them the code runs, tests pass, and the app says plainly
what is missing.

| Name | Where | What | Cost |
|---|---|---|---|
| `KO_DEV_REPO`, `KO_DEV_DISPATCH_TOKEN`, `KO_DEV_REF` | Fly secrets (exist) | start the workflow; a fine-grained token with Actions write on this one repository. `KO_DEV_REF` must be a branch that holds the workflow file | free; each dispatch uses Actions minutes (below) |
| `KO_DEV_CALLBACK_SECRET` | Fly secret (exists) **and** a repository secret of the same value (new) | signs what CI sends back | free |
| `KO_DEV_SERVER_URL` | repository variable (new) | the server's public https origin, for callbacks | free |
| `KO_UI_CANARY_DIR` | Fly env (exists) | e.g. `/data/ui-canary` on the existing 3 GB volume; created if missing (0222) | no new Fly resource; a bundle is about 24 MB, at most `KO_DEV_CANARY_KEEP` (default 10) kept |
| `KO_DEV_MAX_RUNNING` | Fly env (new) | builds at once, 1 to 5, default 1 | bounds parallel minutes |
| `KO_DEV_RUNS_PER_PERSON_MONTH` | Fly env (new) | default 10; 0 blocks everyone without their own number | bounds minutes and model use |
| `KO_DEV_RUNS_PER_MONTH` | Fly env (new) | default 40; 0 blocks | as above |
| `KO_DEV_RUN_STALE_MINUTES` | Fly env (new) | default 240 (the jobs' own limits add up to under 4 hours) | none |
| `KO_DEV_SHAPES_PER_PERSON_DAY` | Fly env (new, 0221) | default 30 | bounds model use |
| `KO_DEV_SHAPING` | Fly env (new, 0221) | `on` (default) or `off` | `on` uses the server's own model (`KO_PROVIDER`/`KO_MODEL`, the operator's key): two short calls per request at most; price depends on the provider and model |
| `KO_DEV_OPERATORS` | Fly secret (new, 0223) | who edits the access list in the app | free |
| `KO_DEV_AGENT_CMD`, `KO_DEV_AGENT_KEY` | repository variable and secret (exist) | the coding agent and its model key | model usage per build; depends on the agent, the model and the turns. Keep the key on an account with a spending limit |
| `KO_DEV_AGENT_MAX_TURNS` | repository variable (new) | default 40, passed to the agent command | bounds model use |
| `KO_DEV_APP_ID`, `KO_DEV_APP_PRIVATE_KEY` | repository secrets (new, optional) | a GitHub App installed on this repository with Contents write and Pull requests write; its token pushes the branch and opens the pull request so CI starts | the App is free; the CI it starts uses Actions minutes |
| `KO_MAIL_PROVIDER`, `KO_MAIL_API_KEY`, `KO_MAIL_FROM`, `KO_PUBLIC_URL` | Fly secrets (exist, sign-in) | reused for dev emails (0222) | Resend sends count toward its plan's limits; depends on plan |

**GitHub Actions minutes.** On a private repository, Linux minutes come from the account's monthly
included minutes, then are billed per minute at a rate that depends on the plan and runner size
(see GitHub's billing page; not stated here). Upper bounds per build, from the job limits:
agent 30 minutes, check 120, pull request 15, report 10, and from 0222 a preview job (two UI builds
and screenshots; its limit is set in 0222 at 45) and a deliver job (10). Real times are unknown
until the first run. With the App token, CI on the pull request also runs (`ci.yml` and, for
`apps/ui/**`, `ui.yml`, up to 90 minutes), and again after every "Ask for a change". `ready` and the
closed workflow use a few minutes each.

## Behaviour (0220)

1. **Postgres store** [server]. When `KO_DATABASE_URL` is set, requests live in control-pg migration
   8 (`0008_dev_requests.sql`): `dev_change_requests` as described in `crates/api/src/dev/store.rs`'s
   module comment, plus `lane text NOT NULL DEFAULT 'ui' CHECK (lane IN ('ui','wide'))`,
   `iteration integer NOT NULL DEFAULT 1`, `run_url text`, `ci text`, `requester_name text NOT NULL`,
   `requester_slug text NOT NULL`, `requester_email text NOT NULL` (normalised; needed for 0222's
   notifications and email; no route returns it), `dispatched_at timestamptz`, and a `status` CHECK holding every value of C2. A table
   `dev_runs (id bigserial, request_id text, tenant_id uuid, person_id uuid, iteration int, kind text
   CHECK (kind IN ('build','revise')), counted_at timestamptz)` with an index on `(counted_at)` and
   `(person_id, counted_at)` counts builds. The SQL lives in `ko-control-pg` (`PgDevRequests`, plain
   row types); the `ChangeRequests` impl that adapts it lives in `ko-api` (`dev/pg.rs`), like
   `PgTicketStore`. `MemoryRequests` stays and passes the same behaviour suite. Without
   `KO_DATABASE_URL` the server logs once that change requests are kept in memory and are lost on a
   restart. If migration 8 is taken by another item when you land, take the next free number.
2. **Atomic limits** [server]. The hourly filing limit (20) counts and inserts in one transaction
   under `pg_advisory_xact_lock` keyed by the person. Choosing the next request to dispatch is one
   transaction under one advisory lock: count `dispatched` (not lost), and if below
   `KO_DEV_MAX_RUNNING` move the oldest waiting `queued` request (by approval time, then
   `created_at`) to `dispatched`. Two processes never pass either limit.
3. **Caps** [server]. Filing (0220) or approving/revising (0221/0222) refuses with 429
   `run_budget_spent` when the person's `runs_used >= runs_limit` (`scope: "person"`) or
   `everyone_used >= everyone_limit` (`scope: "everyone"`); nothing is stored as a new build. Months
   are calendar months in UTC by the injectable clock. A build that cannot start because
   `running >= max_running` is stored `queued` with `waiting: "slot"`, answer `dispatch: "waiting"`.
   With no dispatcher it is `queued` with `waiting: "not_configured"`, answer `dispatch:
   "not_configured"` (today's behaviour). Waiting requests are dispatched in order after any result
   callback, cancel or new approval, and once when the server starts; each is dispatched with the
   inputs of C10.
4. **Lost builds** [server]. A `dispatched` request with no result for `KO_DEV_RUN_STALE_MINUTES`
   since `dispatched_at` is marked `failed` with the "lost track" reason the next time the store is
   read for that person or a slot is chosen; it no longer counts as running. Its build is not given back.
5. **Callback at every outcome** [server, scripts]. The workflow gains a first job `start` (no agent
   code: a checkout of `github.sha` and `scripts/dev/callback.py` only) that sends `started` with
   `run_url`, and the `report` job sends `result.json` (now with `iteration`, `run_url`, `ci`; `outcome`
   is `refused` for `no_changes`, `patch_refused` and `outside_lane`, else as today). `callback.py`
   uses the standard library only (`hmac`, `hashlib`, `json`, `urllib`), reads `KO_DEV_SERVER_URL`
   (https only; `http://127.0.0.1` and `http://localhost` only when `KO_DEV_CALLBACK_ALLOW_LOCAL=1`, for
   the tests) and `KO_DEV_CALLBACK_SECRET` from the environment, never prints either, retries three
   times on no answer or a 5xx (1, 2, 4 seconds; 30 second timeout each, a sleeping Machine wakes on
   the first). Only `start` and `report` hold the secret; neither runs code the agent wrote. When the
   variable or secret is missing, `report` still writes `result.json` and the summary, then fails the
   step with: "The app was not told the result: set the repository variable KO_DEV_SERVER_URL and the
   secret KO_DEV_CALLBACK_SECRET (see docs/DEV-REQUESTS.md)." `start` only warns with the same words.
6. **CI on the pull request** [scripts]. In the `pr` job, when both `KO_DEV_APP_ID` and
   `KO_DEV_APP_PRIVATE_KEY` are set, `scripts/dev/app_token.sh` makes a JWT with `openssl` (RS256,
   10 minutes), asks `GET /repos/{owner}/{repo}/installation` and `POST
   /app/installations/{id}/access_tokens` for a token limited to this repository with
   `contents: write` and `pull_requests: write`, masks it (`::add-mask::`), and the push and `gh pr
   create` use it; `ci` is `will_run`. Otherwise the job uses `github.token` as today, `ci` is
   `needs_a_push`, and the pull request body gains a plain note: "CI did not start on this pull
   request because the workflow pushed it with its own token. Push any commit to the branch, or add
   the GitHub App described in docs/DEV-REQUESTS.md." The secrets reach the step only through `env:`
   and are tested in shell; **no `secrets.` expression appears in any `if:`** (GitHub rejects the file).
   No new third-party action is added. `app_token.sh` takes `KO_DEV_GITHUB_API` (default
   `https://api.github.com`) and `KO_DEV_CURL` (default `curl`) so the tests run it against a stub.
7. **Concurrency** [scripts]. The workflow has `concurrency: { group: dev-request-${{ inputs.request_id }},
   cancel-in-progress: false }`: two runs of one request never overlap. The server is the limit on
   builds at once (rule 3), because a GitHub concurrency group keeps only one pending run and cancels
   the others.
8. **Agent turns** [scripts]. `run_agent.sh` exports `KO_DEV_AGENT_MAX_TURNS` (repository variable,
   default 40, a whole number 1 to 200; anything else is refused with `invalid_request`) to the agent
   command; `docs/DEV-REQUESTS.md` shows it in both worked examples (for a Claude Code style CLI,
   `--max-turns "$KO_DEV_AGENT_MAX_TURNS"`). The 25 minute timeout stays.
9. **UI-only lane** [server, scripts]. A request's `lane` is `ui` unless an engineer sets `wide`
   with R9 (allowed while the request is not `dispatched`, `merged`, `closed` or `cancelled`; writes
   ledger event `dev_request.lane` with the id and the new lane). The lane is a dispatch input.
   `guard_patch.py --lane ui` additionally refuses any path not under `apps/ui/`, with reason
   `outside_lane` (the workflow writes that code, not `patch_refused`); `--lane wide` is today's
   guard. `prepare_request.py` validates `action`, `lane` and `iteration` against fixed patterns and
   writes them to files; scripts read the files, never the inputs. `KO_DEV_ACCESS` people are
   engineers (C1).
10. **The workflow file GitHub rejected** [scripts]. The 40 failed `push` runs with zero jobs
    (December 9 and 10) are how GitHub shows a workflow file it cannot parse: it makes a failed run
    for every push and starts no job. The file names the cause in its own comments: the `runner`
    context was read in a job-level `env:`, where GitHub does not offer it; that was moved to a step
    before December 11, after which no such run appears. Checked against GitHub's context table, the
    current file has no other expression in a place that does not allow it. This spec makes it
    impossible to bring back: `test_dev.py` gains a check of **every** `${{ }}` expression in
    `dev-request.yml` and `dev-request-closed.yml` against the contexts GitHub allows at that key
    (workflow `concurrency`: github, inputs, vars; job `env`: github, needs, strategy, matrix, vars,
    secrets, inputs; job `if`, `runs-on`: github, needs, vars, inputs; job `concurrency`: those plus
    strategy, matrix; job `outputs`, step `env`, `with`, `run`: also job, runner, env, steps, secrets;
    step `if`: the same **without** secrets), plus `on:` holding only known triggers; and
    `scripts/dev/test.sh` runs `actionlint` on both files when it is installed (it prints "not
    installed, skipped" otherwise, like shellcheck). The workflow still has never been dispatched:
    `docs/DEV-REQUESTS.md` keeps "First run" and adds that the file must be on `KO_DEV_REF` (the
    dispatch API only starts a workflow on a branch that holds it).
11. **Plain words in the panel** [ui]. Status chips are C2's words; reasons are the server's text.
    The row shows the date and the page, never a branch. After filing, the panel says by `dispatch`:
    `dispatched` "Your request is being built. It shows here when it is ready to try."; `waiting`
    "Your request is waiting its turn. It starts when the one before it finishes."; `not_configured`
    "Your request is saved. Building is not set up on this server yet, so nobody is working on it.";
    `failed` "Your request is saved, but the build could not be started." followed by the reason.
    "Open pull request" becomes "Open on GitHub" and shows only to an engineer.
12. **Budget in the panel** [ui]. Under the form: "You have used {runs_used} of your {runs_limit}
    builds this month. They reset on {date}." (date in the person's locale, day and month). When
    `runs_limit` is 0: "You can describe changes, but builds are turned off for you." A 429
    `run_budget_spent` says "You have used all your builds this month. They reset on {date}." or, for
    `everyone`, "All builds for this month are used up. They reset on {date}." The text is kept
    beside the form; nothing is lost from the fields.
13. **Lane control** [ui]. An engineer sees on a request that is not running: "Only the app's screens
    may change." with "Allow changes beyond the screens", or when `wide`: "Changes beyond the app's
    screens are allowed." with "Keep to the app's screens". A shaper sees neither button.

## Acceptance tests

**[server]** `crates/api/tests/dev_store_pg.rs` (Postgres, skips without `KO_TEST_DATABASE_URL`) and
`crates/api/tests/dev_runs.rs`:
- `dev_requests_survive_a_restart_on_postgres` (1)
- `memory_and_postgres_stores_pass_the_same_suite` (1)
- `two_processes_never_pass_the_hourly_limit` (2)
- `two_processes_never_pass_max_running` (2, 3)
- `at_most_max_running_build_and_the_next_starts_when_one_finishes` (3)
- `a_person_over_their_monthly_builds_gets_429_and_the_month_resets` (3)
- `zero_monthly_builds_blocks` (3)
- `the_monthly_cap_for_everyone_holds` (3)
- `a_cancelled_waiting_request_gives_its_build_back` (3)
- `a_failed_dispatch_gives_its_build_back_with_a_plain_reason` (3, C3)
- `a_build_with_no_word_is_marked_lost_and_frees_its_slot` (4)
- `the_callback_moves_the_request_at_every_outcome` (5, C10)
- `a_result_for_an_older_iteration_changes_nothing` (C10)
- `the_signature_vectors_match_the_scripts` (C10)
- `only_an_engineer_can_widen_the_lane_and_the_lane_reaches_the_dispatch` (9)
- `the_list_carries_the_budget_and_me_carries_the_role` (C5, C6)
- `reasons_are_plain_sentences` (C3)

**[server]** `crates/control-pg/tests/dev_requests.rs`: `dev_requests_round_trip`,
`claim_next_respects_max_running_across_pools`, `builds_count_by_calendar_month_utc`,
`migration_8_applies_twice_without_change`.

**[scripts]** `scripts/dev/tests/test_dev.py`:
- `test_every_expression_uses_a_context_github_allows_there` (10)
- `test_no_secrets_in_any_if` (6, 10)
- `test_concurrency_group_per_request` (7)
- `test_ten_dispatch_inputs_and_none_in_run_blocks_refs_or_paths` (C10)
- `test_callback_signature_matches_the_server_vectors` (C10)
- `test_callback_is_sent_at_start_and_at_every_outcome` (5; a loopback stub server)
- `test_callback_without_settings_says_so_plainly` (5)
- `test_app_token_when_present_else_github_token_and_a_note` (6; stub curl, throwaway key)
- `test_agent_gets_max_turns_and_a_bad_value_is_refused` (8)
- `test_ui_lane_refuses_paths_outside_apps_ui_with_outside_lane` (9)
- `test_wide_lane_is_the_existing_guard` (9)
- `test_result_json_carries_iteration_run_url_and_ci` (5)

**[ui]** `apps/ui/tests/dev.test.mjs`:
- `dev_status_words_are_plain_and_no_branch_is_shown` (11, C2)
- `dev_filed_messages_say_what_happens_next` (11)
- `dev_github_links_only_for_an_engineer` (11, C4)
- `dev_budget_line_and_reset_date` (12)
- `dev_over_budget_is_said_plainly_and_the_text_is_kept` (12)
- `dev_waiting_its_turn` (11, C2)
- `dev_engineer_allows_changes_beyond_the_screens` (13)
- `dev_shaper_sees_no_lane_control` (13)

## Out of scope

The shape step (0221), previews and iteration (0222), the access table (0223). Erasing a person's
change requests when the person is erased (requests now hold a name and an address: a later spec,
noted for the lead). Running anything on GitHub or a real model from a test.
