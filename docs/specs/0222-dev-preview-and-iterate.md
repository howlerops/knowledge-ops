# 0222 (code): try it, see before and after, ask for a change, hand it to an engineer

- **Wave:** 116
- **Crates:** `ko-api`, `ko-control-pg`; `apps/ui`; `.github/workflows`, `scripts/dev`
- **Depends on:** 0220 (shared contract C2, C4, C6, C8, C10), 0221, 0100 (canary switch)
- **Plan reference:** `findings-and-design.md`, "Shape it", steps 4 to 8 (gaps 5, 6, 11, 12)

## Goal

The person who asked never reads code. When a build is done they get an email and a badge, open the
request, see the page before and after, and switch their own session to the new build with "Try it".
If it is not right, "Ask for a change" sends a follow-up that lands on the same branch and pull
request. "Looks good" takes the pull request out of draft and tells the engineers. When it is merged
the request says Shipped.

## Files you own

As 0220's "Files you own". This spec adds the new workflow `.github/workflows/dev-request-closed.yml`
(server worker) and the `zip` dependency in `crates/api/Cargo.toml`:
`zip = { version = "9.9.0", default-features = false, features = ["deflate-flate2"] }` (already in
`Cargo.lock` through `ko-files`; no new crate enters the lock file).

## Public API (contract)

0220's shared contract: C4 (`handoff`, `screenshots`, `events`), C6 (R10, R11, R12, R14, R15, R21,
R22, R23, `dev_unread` in `/v1/me`), C8, C10 (`ready_for_review`, `ready_failed`, `merged`, `closed`,
upload signing, dispatch inputs `action` and `follow_up`).

## Behaviour

### Server [server]

1. **Storage.** Migration 10 (`0010_dev_preview.sql`): `dev_change_requests.handoff text`;
   `dev_request_events (id bigserial, request_id text, at timestamptz, kind text, iteration int,
   text text)` with an index on `(request_id, id)`; `dev_screenshots (request_id text, which text CHECK
   (which IN ('before','after')), iteration int, png bytea CHECK (octet_length(png) <= 1048576), at
   timestamptz, PRIMARY KEY (request_id, which))` (only the newest iteration is kept);
   `dev_canaries (canary_id text PRIMARY KEY, request_id text, bytes bigint, stored_at timestamptz)`;
   `dev_notifications (id text PRIMARY KEY, tenant_slug text, email text, kind text, request_id text,
   title text, at timestamptz, read_at timestamptz)` with an index on `(tenant_slug, email, at DESC)`.
   The memory store mirrors all of it.
2. **Events.** Every change of C8's kinds appends one event (iteration = the request's at that
   moment). `text` is set only for `change_asked`. R3 returns them oldest first; the list (R2) does not.
3. **Ask for a change (R10).** `message` 1 to 4000 characters (422 otherwise). Allowed when the
   request is `opened`, `check_failed`, `refused` or `failed` and `handoff` is null (409 `wrong_state`
   otherwise); the same caps as approve (429 `run_budget_spent`) and the same 409 `needs_engineer`
   rule. `iteration` goes up by one, `canary_id` and `reason` are cleared, a build is counted, and the
   request is dispatched (or waits) with `action` `revise` when it has a branch, else `build`, and
   `follow_up` = the message. Answer `DevFiled`. Ledger `dev_request.revised` (id and iteration only).
4. **Looks good (R11).** Allowed when `opened` or `check_failed` with `handoff` null; 409
   `not_configured` without a dispatcher. Dispatches `action` `ready` (not a build, no cap), sets
   `handoff` `asked`, event `looks_good`, ledger `dev_request.looks_good`. A failed dispatch leaves
   `handoff` null with the "could not be handed" reason (C3) and answers 200 with the request.
5. **Results (R21)** follow C10's table. `ready_for_review` sets `in_review` and clears `handoff`;
   `ready_failed` clears `handoff` and sets the reason; `merged` and `closed` are final and delete
   the request's stored bundles and screenshots. A result for `opened` or `check_failed` whose
   `canary_id` names no bundle stored by R22 is 422 `invalid_result`.
6. **Bundle upload (R22).** Signed in the upload form (C10). Body limit 40 MiB (declared and read).
   `canary_id` must be 32 lowercase hex characters equal to the first 32 of the SHA-256 of the body
   (422 otherwise). The request must exist and not be `merged`, `closed` or `cancelled` (404 / 409).
   The body is a zip: at most 500 entries, regular files only (no directory escapes, no symbolic
   links, no absolute names, no `..`, no `\`, names of `[A-Za-z0-9._/-]` at most 200 characters and
   6 levels), each at most 32 MiB and at most 128 MiB in all, counted while unpacking (a declared size
   is not trusted), with `index.html` at the top. Anything else is 422 and leaves nothing behind. It
   is unpacked into a fresh hidden directory inside `KO_UI_CANARY_DIR` and renamed to `<canary_id>`;
   a second upload of the same id answers 200 and writes nothing. Before unpacking, the free space of
   that directory's volume minus the unpacked size must stay above `KO_MIN_FREE_MB` (default 300; the
   `ko_files::FreeSpaceProbe` the files crate uses), else 507 `no_room`. After storing, bundles of
   `merged`, `closed` and `cancelled` requests are removed, then the oldest beyond
   `KO_DEV_CANARY_KEEP` (default 10). With `KO_UI_CANARY_DIR` unset R22 is 404. When it is set and the
   directory is missing but its parent exists, the server creates it at start (mode 0700).
7. **Screenshots (R23).** Signed in the upload form. Body a PNG (magic bytes) of at most 1 MiB. `n`
   must be the request's current iteration, else 200 `{ stored: false, stale: true }`. Stored in
   `dev_screenshots`, replacing an older iteration's. R12 returns it to the owner or an engineer, 404
   otherwise or when there is none.
8. **Notifications.** Written in the same step as the result that causes them, keyed by tenant slug
   and normalised email (so an engineer listed by address gets them). To the requester:
   `ready_to_try` on `opened` or `check_failed`; `needs_you` on `refused`, `failed` (a lost build and a
   failed dispatch included) and `ready_failed`; `shipped` on `merged`; `not_shipped` on `closed`. To
   every engineer except the requester: `ready_for_review` on `ready_for_review`. R14 and R15 serve the
   caller's own; `dev_unread` in `/v1/me` is the count of unread.
9. **Email.** When the sign-in mailer (`KO_MAIL_*`) and `KO_PUBLIC_URL` are set, each notification is
   also mailed, best effort, after the store write, never failing the callback; a failure is logged
   without the address. Fixed words; the title is cut to 120 characters, control characters removed,
   and HTML-escaped in the HTML part; no description, no plan, no follow-up text:
   - ready_to_try: subject "Your change is ready to try"; text "Your change request "{title}" is
     ready. Open the app, choose Dev panel, and try it.\n\n{public url}"
   - needs_you: "Your change request needs you" / "Something stopped your change request "{title}".
     Open the app and choose Dev panel to see what happened.\n\n{public url}"
   - shipped: "Your change has shipped" / "Your change request "{title}" is now in the app for
     everyone.\n\n{public url}"
   - not_shipped: "Your change request was closed" / "Your change request "{title}" was closed without
     shipping. Open the app and choose Dev panel to see it.\n\n{public url}"
   - ready_for_review: "A change request is ready for review" / "A change request, "{title}", is ready
     for review.\n\n{pull request url}\n\n{public url}"

### Workflow and scripts [scripts]

10. **Actions.** Every existing job gets `if:` on `inputs.action` (`build` or `revise`); comparing an
    input with a constant in `if:` is allowed (job `if` may read `inputs`). `prepare_request.py`
    validates `action`, `iteration` and `follow_up` (control characters, 4000 characters; required and
    non-empty for `revise`, empty otherwise) and writes `action.txt`, `iteration.txt`, `follow_up.md`.
11. **Revise on the same branch.** In `revise`, each job keeps today's checkout of `github.sha` at the
    workspace root, and all scripts run from there. The request's branch `dev/<id>` (the id read from
    the validated `request_id.txt`, never from an input expression) is fetched into
    `$RUN_DIR/branch`; the agent, the patch, the check and the push work there. The agent job records
    the branch head in `branch_head.txt` (artifact). The prompt gets the follow-up as a third data
    block and says: "This is a follow-up on the same branch. The earlier changes are already in the
    working tree. Change only what the follow-up asks." The `pr` job checks the remote branch head
    still equals `branch_head.txt` (else reason `branch_changed`, nothing pushed), pushes fast forward
    without force, finds the open pull request with head `dev/<id>` (none: `pull_request_failed`), and
    adds a comment from a file: the follow-up and the agent's summary in code fences, and a link to
    this run's preview artifact. Result and `iteration` as in 0220.
12. **Preview job.** After `pr` succeeds, a `preview` job (`contents: read`, no secret, 45 minutes)
    builds the web UI twice with the pinned nsh (v0.8.0, as `ui.yml`): "before" from `github.sha`,
    "after" from the branch head just pushed. `scripts/dev/preview.mjs` (from the `github.sha`
    checkout) serves each build with that checkout's `apps/ui/tests/mock-api.mjs`, signs in with a mock
    dev token, opens the route (from `route.txt`; a route that is not a same-site path of
    `[A-Za-z0-9/_.~?=&%-]` becomes `/`), and takes a window screenshot at the viewport and theme of
    `pointed.txt` (`viewport WxH`, `light|dark theme`; default 1280x800 light). A PNG over 1 MiB is
    taken again at device scale 1. It zips the "after" build (entries sorted, fixed times) and uploads
    `bundle.zip`, `before.png`, `after.png` as the artifact `dev-request-preview`. The job runs code the
    agent wrote and holds nothing worth stealing.
13. **Deliver job.** After `preview` and `report`, a `deliver` job (`contents: read`, `actions: read`,
    the callback secret, 10 minutes, no checkout but `github.sha`) runs `scripts/dev/deliver.py`: checks
    sizes and PNG magic, computes the canary id, sends R22, both R23, then R21 again with the same
    result and the `canary_id` (0100's late canary). A failure here is a warning in the run; the
    request keeps its result without a preview.
14. **Ready.** A `ready` job (`if: inputs.action == 'ready'`; `contents: read`, `pull-requests:
    write`, the callback secret and, when present, the App token of 0220) finds the open draft pull
    request with head `dev/<id>` on this repository, runs `gh pr ready`, and sends `ready_for_review`
    with its link; any failure sends `ready_failed` with reason `ready_failed`. Nothing else runs.
15. **Merged or closed.** New `.github/workflows/dev-request-closed.yml`: `on: pull_request_target:
    types: [closed]` only; one job with `if:` head ref starting `dev/cr_` and head repository equal to
    this repository; `permissions: contents: read`; checks out `github.sha` (the base branch; never the
    pull request's head); `callback.py` sends `merged` or `closed` (from `github.event.pull_request.merged`
    passed through `env:`) with the pull request link. The request id comes from the head ref through
    `env:` and is validated by the script. The same expression test as 0220 rule 10 covers this file.
16. **Docs.** `docs/DEV-REQUESTS.md` describes the three actions, the preview and deliver jobs, the
    closed workflow, notifications, and the minutes each adds (0220 C11).

### Panel [ui]

17. **Timeline and history.** Each request card shows C2's five steps (current, done, problem marks;
    each step's accessibility label says its state, e.g. "Building, current") and a "What happened"
    list from `events`, each in plain words with its time ("You asked for a change: ..." quoting the
    person's message for `change_asked`). Cards show "Try {iteration}" when `iteration` is above 1.
18. **Try it and pictures.** On `opened` or `check_failed` with a `canary_id`, "Try this build" becomes
    "Try it" (same switch). When `screenshots.iteration` equals `iteration`, "Before" and "After" images
    (fetched from R12 with the session; accessibility labels "Before the change" and "After the
    change") side by side, stacked on a phone; a picture that fails to load says "This picture is not
    available."
19. **Ask for a change.** On `opened`, `check_failed`, `refused` or `failed` with no `handoff`: "Ask
    for a change" opens a field "What should be different?" and Send (R10). The card goes back to
    Building. Budget refusals as 0220 rule 12.
20. **Looks good.** On `opened` or `check_failed` with no `handoff`: "Looks good" (R11) with the line
    "An engineer reviews it before it reaches everyone." Then the card reads "Handing to an engineer",
    then "With an engineer", then "Shipped" or "Not shipped". A 409 `not_configured` says "Handing to an
    engineer is not set up on this server yet."
21. **Badge and new items.** The three "Dev panel" buttons in `Chrome.tsx` show `dev_unread` when
    above 0 (accessibility label "Dev panel, {n} new"). The panel opens with a "New" list from R14
    (C8's words and the title); a tap scrolls to that request. Opening the panel marks all read (R15
    `all: true`) and the badge clears. The count is read again when the panel closes and when the tab
    is shown again.
22. **Engineers.** An engineer has "Mine" and "Everyone's" (R2 `scope=all`) with the requester's
    name and workspace on each card from others; others' cards are read only, except the lane control
    of 0220.

## Acceptance tests

**[server]** `crates/api/tests/dev_preview.rs`:
- `ask_for_a_change_counts_a_build_and_dispatches_revise_on_the_same_branch` (3)
- `ask_for_a_change_without_a_branch_builds_again` (3)
- `a_result_for_the_previous_try_is_stale` (3, 5)
- `looks_good_dispatches_ready_and_the_callback_puts_it_in_review` (4, 5)
- `looks_good_without_a_dispatcher_is_409_not_configured` (4)
- `ready_failed_gives_it_back_with_a_plain_reason` (5)
- `merged_shows_shipped_and_removes_the_bundle` (5, 6)
- `a_bundle_upload_is_signed_with_its_path_and_content_addressed` (6, C10)
- `a_hostile_zip_is_refused_and_leaves_nothing` (6: traversal, link, too many, too big while unpacking, no index.html)
- `a_bundle_that_would_fill_the_disk_is_507` (6)
- `only_the_newest_bundles_are_kept` (6)
- `a_result_naming_a_bundle_never_uploaded_is_refused` (5)
- `screenshots_of_the_current_try_are_stored_and_served_to_the_owner_only` (7)
- `notifications_go_to_the_requester_and_review_ones_to_engineers` (8)
- `mail_carries_the_title_but_never_the_description_and_a_failure_is_quiet` (9; `RecordingMailer`)
- `events_tell_the_story_in_order` (2)

**[scripts]** `scripts/dev/tests/test_dev.py`:
- `test_revise_works_on_the_branch_and_runs_scripts_from_the_base` (11; local bare remote)
- `test_revise_refuses_when_the_branch_moved` (11)
- `test_revise_comments_on_the_existing_pull_request` (11; stub `gh`)
- `test_preview_route_is_kept_to_a_same_site_path` (12)
- `test_deliver_signs_uploads_with_the_path` (13; loopback stub)
- `test_ready_job_sends_ready_for_review_or_ready_failed` (14)
- `test_closed_workflow_never_checks_out_the_pull_request_head` (15)
- `test_follow_up_is_a_data_block` (10, 11)

**[ui]** `apps/ui/tests/dev.test.mjs`:
- `dev_timeline_and_history_in_plain_words` (17)
- `dev_try_it_and_before_after_pictures` (18)
- `dev_missing_picture_is_said` (18)
- `dev_ask_for_a_change_sends_the_message_and_shows_building` (19)
- `dev_looks_good_then_with_an_engineer_then_shipped` (20)
- `dev_badge_counts_new_and_clears_when_opened` (21)
- `dev_engineer_sees_everyones_requests_read_only` (22)

## Out of scope

Previews of server changes (a preview deployment per request). Attaching the pictures to the pull
request itself (the comment links the run's artifact). Comments on the preview. A setting to stop
dev emails.
