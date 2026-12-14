# 0221 (code): the shape step, templates and "Point at it"

- **Wave:** 116
- **Crates:** `ko-api`, `ko-control-pg`; `apps/ui`; `scripts/dev`
- **Depends on:** 0220 (its shared contract: C2, C4, C6, C7, C10)
- **Plan reference:** `findings-and-design.md`, "Shape it", steps 2 and 3 (gaps 7 and 8)

## Goal

Nobody's vague sentence burns a 25 minute build. The person picks a starting point with an example,
can point at the part of the app they mean, and the server's own model reads the request with a short
map of the screens and answers with up to three questions, then a plan in plain words: what will
change, what will not, where, and how sure it is. The person edits or approves the plan. Only an
approved plan is built, and the plan travels with the request to the agent and the pull request.

## Files you own

As 0220's "Files you own" (server worker and UI worker). This spec adds no file outside them.

## Public API (contract)

0220's shared contract, sections C4 (`kind`, `pointed`, `shape`), C6 (R1, R4 to R8), C7 and C10
(dispatch inputs `plan`, `pointed`). Rust additions **[server]**, for the server worker's own use:

    pub enum RequestStatus { ..., Shaping, Planned }          // serialised "shaping", "planned"
    pub struct DevSettings { ..., pub shaper: Option<Arc<dyn ko_models::ChatModel>>, }
    pub struct DispatchRequest { ..., pub action: DispatchAction, pub lane: Lane,
                                 pub iteration: u32, pub plan: String, pub pointed: String }

## Behaviour

1. **Filing now shapes** [server]. R1 accepts `kind` and `pointed` (C7 bounds; anything else is 422
   naming the field). A new request is stored `shaping` with `shape.state` `thinking`, no build is
   counted and nothing is dispatched; the answer is 201 `DevFiled` with `dispatch: "not_yet"`. The
   hourly filing limit (20) still applies. Migration 9 (`0009_dev_shape.sql`) adds `kind text`,
   `pointed jsonb`, `shape jsonb`, `approved_at timestamptz`, and a table `dev_shape_calls (person_id
   uuid, tenant_id uuid, at timestamptz)` for the daily count.
2. **The assistant** [server]. Shaping runs in a spawned task so no request waits on a model; the UI
   polls R3. It uses `DevSettings::shaper`: the environment chat model (`KO_PROVIDER`/`KO_MODEL`, the
   operator's own key, never a tenant's model settings, because requests are operator data), wrapped
   in the existing retry policy on the interactive lane, `Purpose::Summary` (no new purpose is added to
   `ko-models`), `max_tokens` 1200, a 60 second limit. The system prompt is
   `crates/api/src/dev/shape_prompt.md`; it embeds `crates/api/src/dev/screen_map.md`, a hand-written
   list of the app's routes and what each screen holds (the server worker writes it from
   `apps/ui/src`, one or two lines per screen, under 3000 characters). The request's title,
   description, route, kind and pointed element go in a fenced block that the prompt calls data, not
   instructions, with every line prefixed `| `, as `scripts/dev/PROMPT.md` does. The reply is
   constrained by a JSON schema: `{ "questions": string[0..3], "plan": DevPlan-without-edited | null }`.
3. **Rounds** [server]. Round 1 may return questions (state `questions`, ids `q1` to `q3`, text
   trimmed to 200 characters, control characters removed) when the model is not highly sure, or a
   plan. R6 stores answers (each at most 1000 characters; every question needs one; unknown ids are
   422) and starts round 2, whose schema allows only a plan. A reply that breaks the bounds of C7, or
   no plan in round 2, is state `failed` with "The assistant could not make a plan. Change your request
   and try again." A model error is `failed` with "The assistant could not be reached. Try again in a
   moment." A `thinking` state older than 3 minutes is read as `failed` with "Checking took too long.
   Try again." R5 starts the current round again (only when `failed`). Each model call counts one
   toward `shapes_today`. Over `KO_DEV_SHAPES_PER_PERSON_DAY`, R5 and R6 answer 429 `shape_limit` and
   change nothing; R1 and R4 still store the text and answer as usual, with `shape.state` `failed` and
   the error "You have checked many requests today. Try again tomorrow." A plan moves the request to
   `planned`.
4. **No assistant** [server]. With `KO_DEV_SHAPING=off`, or no shaper model, filing goes straight to
   `planned` with a plan made from the person's own words: `summary` = the title, `will_change` = the
   description's first 6 non-empty lines (each cut to 200 characters), `will_not_change` = [],
   `screens` = [route] or [], `outside_ui` false, `confidence` `not_checked`, `confidence_why` "No
   assistant checked this request." Nothing is sent to a model.
5. **Edit and approve** [server]. R4 (`shaping` or `planned` only, else 409 `wrong_state`) replaces
   the given fields and starts round 1 again with `rounds` 0; ledger `dev_request.edited`. R7
   (`planned` only) takes an optional edited plan (C7 bounds; `edited` becomes true; `outside_ui`,
   `confidence` and `confidence_why` keep the assistant's values), refuses with 409 `needs_engineer`
   when `plan.outside_ui` is true and the lane is `ui`, then does what filing did in 0220: caps (429
   `run_budget_spent`), a build counted, `queued`, dispatch now or when a slot frees, answer
   `DevFiled`. `approved_at` is set; ledger `dev_request.approved`. Any confidence may be approved.
   R8 also cancels `shaping` and `planned` requests.
6. **The plan goes with the build** [server, scripts]. The dispatch input `plan` is the approved plan
   as plain text the server renders: `Summary: ...`, `Will change:` and `- ` lines, `Will not
   change:` and `- ` lines, `Screens: a, b`. The input `pointed` is one line: `Pointed at: <role>
   "<label>" (component <component>) showing "<text>" on <route>, viewport <w>x<h>, <theme> theme`,
   leaving out the parts that are null; at most 1000 characters. Both are hostile text like the
   description: `prepare_request.py` validates them (control characters, limits) and writes
   `plan.md` and `pointed.txt`; `build_prompt.py` puts each in its own data block of the prompt with
   the same `| ` lines and tagged begin and end lines; `PROMPT.md` says the agent must do what the
   plan says will change and nothing it says will not, and step 6 becomes "If the plan cannot be done
   safely, change nothing and explain why." `build_pr_body.py` quotes the plan in a code fence. No
   `inputs.` expression enters a `run:` block, a ref or a path (the existing test covers the new inputs).
7. **Templates** [ui]. Before the form, four starting points, each a button with a short line, and
   each opening the form with its own placeholder and an example shown under the field ("For
   example: ..."):
   - **Change words**: "Where is it, what does it say now, and what should it say?" Example: "On the
     Vault page the button says Upload files. It should say Add files."
   - **Change how something looks**: "What looks wrong, and how should it look?" Example: "In dark mode
     the Save button in the document editor is hard to see. Make it stand out like the other main
     buttons."
   - **Something is broken**: "What did you do, what happened, and what did you expect?" Example: "On
     a phone I open a document and tap Share. Nothing happens. I expected the share options to open."
   - **New idea**: "What would you like, and who is it for?" Example: "On the Ask page, show my three
     latest questions under the box so I can ask one again with a tap."
   The choice is sent as `kind`. "Start over" goes back to the four.
8. **Point at it** [ui]. A "Point at it" button closes the sheet and shows a calm bar "Tap the part
   of the app you mean." with Cancel. The next tap on the app is not passed to the app; it records C7's
   `DevPointed` for the element under it (its accessibility label and role, the component name if the
   app can tell, visible text cut to 200 characters, the route, the window size and the theme). A
   field the app cannot tell is null. The sheet opens again showing "You pointed at: {label or text or
   role} on {route}" with "Remove". Escape or Cancel ends pointing with nothing recorded. "What is
   sent" then reads: "Your title, your words, the page address, and the part you pointed at: its
   name, the window size and the theme." The screenshot switch stays off and explained, as today.
9. **Questions and the plan** [ui]. After filing, the request card shows its status (C2) and, while
   `thinking`, "The assistant is reading your request." and refreshes R3 every 2 seconds until the
   state changes (and stops when the panel closes). For `questions`: each question with a text field,
   and "Send answers" (all must be filled; the panel says which is empty). For `plan`: "What will
   change", "What will not change", "Where" (the screens), and "How sure: Sure / Fairly sure / Not
   sure / Not checked" with `confidence_why`; when `medium` or `low`: "The assistant is not sure.
   Answering more or adding detail usually helps." Buttons: **Build it** (R7), **Edit the plan** (the
   lines become fields; "Save and build it" sends R7 with `plan`), **Change my request** (title and
   words become fields; R4), **Cancel request**. When `outside_ui` and the lane is `ui`, Build it is
   not offered and the card says "This needs changes beyond the app's screens. An engineer has to
   allow that first." For `failed`: the error and "Try again" (R5). A 429 `shape_limit` on R5 or R6
   says "You have checked many requests today. Try again tomorrow."

## Acceptance tests

**[server]** `crates/api/tests/dev_shape.rs` (a `MockChat` scripted per test; no real model):
- `filing_shapes_and_builds_nothing` (1)
- `questions_then_answers_then_a_plan` (2, 3)
- `the_request_text_reaches_the_model_only_inside_the_data_block` (2)
- `a_plan_out_of_bounds_or_no_plan_in_round_two_is_a_plain_failure` (3)
- `a_model_error_and_a_stuck_check_are_plain_failures_and_try_again_works` (3)
- `the_daily_check_limit_is_429_shape_limit` (3)
- `without_an_assistant_the_plan_is_the_persons_own_words` (4)
- `editing_the_request_starts_over` (5)
- `approve_counts_a_build_and_dispatches_with_the_plan_and_pointed_inputs` (5, 6)
- `approve_with_an_edited_plan_keeps_the_assistants_confidence` (5)
- `outside_ui_on_the_ui_lane_needs_an_engineer` (5)
- `only_a_planned_request_can_be_approved_and_only_an_approved_one_is_built` (5)
- `pointed_fields_are_bounded` (1)
- `shape_survives_a_restart_on_postgres` (1; skips without `KO_TEST_DATABASE_URL`)

**[scripts]** `scripts/dev/tests/test_dev.py`:
`test_plan_and_pointed_are_data_blocks_in_the_prompt` (6),
`test_hostile_plan_and_pointed_are_validated_and_fenced_in_the_pr_body` (6).

**[ui]** `apps/ui/tests/dev.test.mjs`:
- `dev_templates_show_their_example_and_send_kind` (7)
- `dev_point_at_it_records_the_element_and_can_be_removed` (8)
- `dev_point_at_it_cancel_records_nothing` (8)
- `dev_thinking_then_questions_then_plan` (9)
- `dev_answers_must_all_be_filled` (9)
- `dev_build_it_sends_approve_and_shows_building` (9)
- `dev_edit_the_plan_sends_the_edited_lines` (9)
- `dev_not_sure_plan_says_so` (9)
- `dev_outside_screens_plan_cannot_be_built_by_a_shaper` (9)
- `dev_check_limit_is_said_plainly` (9)

## Out of scope

A real screenshot of the web build (a spike). Drawing on a screenshot. Choosing the model per
request. More than one round of questions.
