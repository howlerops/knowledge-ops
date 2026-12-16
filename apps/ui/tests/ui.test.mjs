// Playwright checks for the built app. Run with `node tests/run.mjs` (see README.md).
// Each test gets a fresh browser context and a reset mock API.
import test, { before, after, beforeEach, afterEach } from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { startMock, Q, BLOCKS } from "./mock-api.mjs";
import { assertNoOverflow, overflowing } from "./overflow.mjs";
import { forceNarrowMeasure } from "./forced.mjs";

const require = createRequire(import.meta.url);
const { chromium, devices } = require("playwright");

const here = path.dirname(fileURLToPath(import.meta.url));
const staticDir = process.env.UI_OUT_DIR ?? path.join(here, "..", ".nsh", "out", "KnowledgeOps");
const shotDir = path.join(here, "..", "docs");
const LONG = 20000; // ms: the first paint of a wasm app is slow on a loaded machine

let mock, browser, ctx, page;

before(async () => {
  mock = await startMock({ staticDir });
  browser = await chromium.launch();
});
after(async () => {
  await browser?.close();
  await mock?.close();
});
beforeEach(async () => {
  mock.reset();
  ctx = await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 });
  page = await ctx.newPage();
  page.setDefaultTimeout(LONG);
});
afterEach(async () => {
  await ctx.close();
});

const text = (t, opts) => page.getByText(t, { exact: false, ...opts }).first();
const visible = async (t) => text(t).waitFor({ state: "visible" });
const body = (pg = page) => pg.evaluate(() => document.body.innerText);
const requests = (method, p) => mock.log.filter((r) => r.method === method && r.path === p);
// Labels also appear on the text drawn above a field, so address the field itself.
const field = (pg, label) => pg.locator(`input[aria-label="${label}"], textarea[aria-label="${label}"]`);
const composer = (pg = page) => field(pg, "Question");
const button = (name, pg = page) => pg.getByRole("button", { name, exact: true });
const nav = (name) => button(name).click();
// Asks go to the server thread: POST /v1/threads/{id}/ask with `{ message }`.
const askPaths = () => mock.log.filter((r) => r.method === "POST" && /^\/v1\/threads\/[^/]+\/ask$/.test(r.path));

async function signIn(token, startPath = "/", pg = page) {
  await pg.goto(mock.url + startPath);
  await field(pg, "Dev token").fill(token);
  await pg.getByRole("button", { name: "Sign in" }).click();
  // Signed in once any shell is drawn: the sidebar ("New question"), the phone bar ("More") or, for a layout with
  // neither, the top bar the app adds ("Open menu"). Waiting for one after another made a layout without a sidebar
  // pass only when the default shell flashed up before the layout arrived.
  await button("New question", pg).first().or(button("More", pg)).or(button("Open menu", pg)).first().waitFor({ state: "visible" });
}
/** The colour the app's root is drawn in (the page behind the wash): what `host.js` reads too. */
const pageColour = (pg = page) =>
  pg.evaluate(() => {
    const root = document.querySelector("#app .nsh-root");
    const canvas = root && [...root.children].find((c) => c.classList.contains("nsh-v"));
    return canvas ? getComputedStyle(canvas).backgroundColor : "";
  });
/** The page colours of the looks (spec 0210 Iron Rain, the default; spec 0191 Glass). */
const IRON_RAIN_BG = { light: "rgb(250, 250, 247)", dark: "rgb(9, 9, 10)" };
const GLASS_BG = { light: "rgb(242, 242, 247)", dark: "rgb(8, 8, 12)" };
/** nsh keeps the app's `Storage` in `localStorage` under `nsh:<nsh.json id>:`; the look is `ko.look` (ui/looks.ts). */
const LOOK_KEY = `nsh:${JSON.parse(fs.readFileSync(path.join(here, "..", "nsh.json"), "utf8")).id}:ko.look`;
/** Every page of `context` opens with `look` chosen on the device, as if the person had picked it in Customise. */
const useLook = (context, look) => context.addInitScript(([k, v]) => localStorage.setItem(k, v), [LOOK_KEY, look]);
async function ask(q, pg = page) {
  await composer(pg).fill(q);
  await pg.keyboard.press("Enter");
}
const until = async (fn, what) => {
  for (let i = 0; i < 200; i++) {
    if (await fn()) return;
    await page.waitForTimeout(50);
  }
  assert.fail(`timed out waiting for ${what}`);
};

test("ui_sign_in_shows_person", async () => {
  await page.goto(mock.url + "/");
  await field(page, "Dev token").fill("wrong");
  await page.getByRole("button", { name: "Sign in" }).click();
  await visible("missing or invalid bearer token (unauthorized, HTTP 401)");
  await field(page, "Dev token").fill("ann-token");
  await page.getByRole("button", { name: "Sign in" }).click();
  await visible("Northwind");
  await visible("What would you like to know, Ann?");
  await visible("member");
  assert.equal(requests("GET", "/v1/me").at(-1).auth, "ann-token");
  // The token is kept in memory only.
  const stored = await page.evaluate(() => JSON.stringify([{ ...localStorage }, { ...sessionStorage }]));
  assert.ok(!stored.includes("ann-token"), `token found in web storage: ${stored}`);
});

test("ui_empty_state_composer_centred_then_docked", async () => {
  await signIn("ann-token");
  mock.releaseAsk();
  const vh = 900;
  const before = await composer().boundingBox();
  assert.ok(before.y > vh * 0.3 && before.y + before.height < vh * 0.75, `not centred: ${JSON.stringify(before)}`);
  await ask(Q.default);
  await visible("Northwind has 42 active customers");
  const after = await composer().boundingBox();
  assert.ok(after.y > vh * 0.8, `not docked: ${JSON.stringify(after)}`);
  assert.ok(!(await body()).includes("Shift+Enter for a new line"), "the hint shows again after the first question");
});

test("ui_enter_sends_shift_enter_newline", async () => {
  await signIn("ann-token");
  mock.releaseAsk();
  await composer().click();
  await page.keyboard.type("first line");
  await page.keyboard.press("Shift+Enter");
  await page.keyboard.type("second line");
  assert.equal(askPaths().length, 0, "Shift+Enter sent");
  assert.equal(await composer().inputValue(), "first line\nsecond line");
  await page.keyboard.press("Enter");
  await until(() => askPaths().length === 1, "the request");
  assert.equal(askPaths()[0].body.message, "first line\nsecond line");
});

test("ui_stop_button_aborts_stream", async () => {
  await signIn("ann-token");
  await ask(Q.default); // held after `ack`
  await visible("Let me look through what's recorded");
  await button("Stop").click();
  await until(() => mock.aborted === 1, "the server to see the abort");
  await visible("You stopped this answer.");
  await visible("Let me look through what's recorded"); // what arrived stays
  await button("Send").waitFor({ state: "visible" });
});

test("ui_steps_collapse_to_summary_and_expand", async () => {
  await signIn("ann-token");
  await ask(Q.default);
  mock.releaseTools();
  await visible("Following connections");
  await visible("Checking for disagreements");
  assert.ok(!(await body()).includes("Searched, read"), "summary before the terminal event");
  mock.releaseAsk();
  await visible("Searched, read 1 summary, followed connections, checked for disagreements ·");
  assert.ok(!(await body()).includes("Following connections"), "rows still shown");
  await visible("Let me look through"); // the acknowledgement stays
  await button("Show steps").click();
  await visible("Following connections");
  await button("Hide steps").click();
  await until(async () => !(await body()).includes("Following connections"), "rows to collapse");
});

test("ui_citation_chip_opens_evidence_at_that_citation_and_esc_restores_focus", async () => {
  await signIn("ann-token");
  mock.releaseAsk();
  await ask(Q.default);
  await visible("Northwind has 42 active customers");
  const chip = button("Citation 3");
  await chip.waitFor({ state: "visible" });
  await chip.focus();
  await page.keyboard.press("Enter");
  const panel = page.getByRole("region", { name: "Evidence" });
  await panel.waitFor({ state: "visible" });
  const t = await panel.innerText();
  assert.ok(t.includes("New customers are onboarded"), t);
  assert.ok(t.includes("1 underlying source"), t);
  await page.keyboard.press("Escape");
  await panel.waitFor({ state: "hidden" });
  await until(() => page.evaluate(() => document.activeElement?.getAttribute("aria-label") === "Citation 3"), "focus on the chip");
});

test("ui_sources_overflow_opens_panel", async () => {
  await signIn("ann-token");
  mock.releaseAsk();
  await ask(Q.overflow);
  await button("2 more sources").click();
  const panel = page.getByRole("region", { name: "Evidence" });
  await panel.waitFor({ state: "visible" });
  const t = await panel.innerText();
  assert.ok(t.includes("Contoso has been a customer since 2019") && t.includes("main contact"), t);
});

test("ui_conflict_callout_links_to_conflict", async () => {
  await signIn("ann-token");
  mock.releaseAsk();
  await ask(Q.payment);
  await visible("People disagree about this");
  await visible("Contoso payment terms disagree");
  await button("See the disagreement").click();
  await visible("Contoso pays net 60.");
  assert.equal(new URL(page.url()).pathname, "/conflicts");
});

test("ui_unanswered_and_clarify_states", async () => {
  await signIn("ann-token");
  mock.releaseAsk();
  await ask(Q.unanswered);
  await visible("I couldn't answer that from what's recorded");
  await visible("It's been added to the questions to ask people");
  await button("See open questions").click();
  assert.equal(new URL(page.url()).pathname, "/questions");
  await nav("Ask");
  await ask(Q.clarify);
  await visible("Which contract do you mean");
  await until(() => page.evaluate(() => document.activeElement?.getAttribute("aria-label") === "Question"), "the composer to take focus");
});

test("ui_unanswered_says_why_in_one_sentence", async () => {
  await signIn("ann-token");
  mock.releaseAsk();
  await ask(Q.unanswered);
  await visible("Nothing recorded mentions this yet.");
  await ask(Q.notAnswering);
  await visible("What's recorded doesn't answer this.");
});

test("ui_views_only_answer_shows_its_basis", async () => {
  await signIn("ann-token");
  mock.releaseAsk();
  await ask(Q.views);
  await visible("One account manager's impression");
  await visible("Based on people's impressions, not measured facts");
  await visible("Low confidence");
  // A fact-based answer carries no such line.
  await ask(Q.payment);
  await visible("People disagree about this");
  assert.equal(await text("Based on people's impressions, not measured facts").count(), 1);
});

test("ui_stream_error_keeps_content_and_retry_works", async () => {
  await signIn("ann-token");
  await ask(Q.error);
  await visible("the model provider failed (model_unavailable)");
  await visible("Let me look through what's recorded");
  await visible("Searching what's recorded");
  await visible("break"); // the detail, cut to what it adds
  await button("Try again").click();
  await until(() => askPaths().length === 2, "the second request");
  assert.deepEqual(askPaths().map((r) => r.body.message), [Q.error, Q.error]);
  await visible("the model provider failed (model_unavailable)");
});

test("ui_follow_up_uses_the_server_thread", async () => {
  // The server owns the conversation: a follow-up is a message to the same thread, with no
  // history in the body (spec 0033; the old client-side history is gone).
  await signIn("ann-token");
  mock.releaseAsk();
  await ask(Q.default);
  await visible("Northwind has 42 active customers");
  await ask(Q.payment);
  await visible("People disagree about this");
  const [first, second] = askPaths();
  assert.deepEqual(first.body, { message: Q.default });
  assert.deepEqual(second.body, { message: Q.payment });
  assert.equal(first.path, second.path, "the follow-up went to another thread");
  assert.equal(requests("POST", "/v1/threads").length, 1, "one thread is created, on the first question");
  assert.equal(requests("POST", "/v1/ask").length, 0, "the threadless route is not used");
});

test("ui_suggestions_come_from_ontology", async () => {
  await signIn("ann-token");
  for (const t of ["Customers", "Contracts", "Products"]) await visible(`What do we know about our ${t}?`);
  await visible("What do people disagree about?");
  assert.ok(!(await body()).includes("Suppliers?"), "more than four suggestions");
  mock.releaseAsk();
  await button("What do we know about our Customers?").click();
  await until(() => askPaths().length === 1, "the request");
  assert.equal(askPaths()[0].body.message, "What do we know about our Customers?");
});

test("ui_sidebar_collapse_recents_and_locked_rows", async () => {
  await signIn("ann-token");
  mock.releaseAsk();
  await ask(Q.default);
  await visible("Northwind has 42 active customers");
  const recent = button(`Recent: ${Q.default}`);
  await recent.waitFor({ state: "visible" });
  await button("New question").click();
  await visible("What would you like to know, Ann?");
  await recent.click();
  await visible("Northwind has 42 active customers");
  // Collapse to the icon rail.
  await button("Collapse sidebar").click();
  await button("Expand sidebar").waitFor({ state: "visible" });
  const w = await button("New question").boundingBox();
  assert.ok(w.width < 56, `still wide: ${w.width}`);
  assert.ok(!(await body()).includes("Open questions"), "labels still shown");
  await button("Expand sidebar").click();
  await visible("Open questions");
  // `/v1/me` says a member cannot merge: the Ledger row is marked at once, and opening it
  // explains why without sending a request the server would refuse (spec 0033: `can`).
  const lockedAtOnce = await button("Ledger").evaluate((el) => el.getAttribute("aria-description") ?? "");
  assert.match(lockedAtOnce, /Restricted/, "the lock is there before the screen is opened");
  await nav("Ledger");
  await visible("The ledger is for leads and owners");
  assert.equal(requests("GET", "/v1/ledger?limit=200").length, 0, "a doomed request was sent");
  await until(
    async () => /Restricted/.test((await button("Ledger").evaluate((el) => el.getAttribute("aria-description") ?? el.getAttribute("title") ?? el.outerHTML))),
    "the lock on the Ledger row",
  );
});

test("ui_interview_bubbles_confidential_lock_and_saved_tick", async () => {
  await signIn("ann-token");
  await nav("Interviews");
  await field(page, "Topic").fill("Contoso payments");
  await button("Start interview").click();
  await visible("how does Contoso usually pay its invoices");
  assert.deepEqual(requests("POST", "/v1/interviews")[0].body, { topic: "Contoso payments", language: "en" });
  const reply = field(page, "Your reply");
  await reply.fill("They pay in 30 days.");
  await page.keyboard.press("Enter");
  await visible("When a payment is late");
  await visible("Saved");
  await button("Confidential").click();
  await visible("Only people cleared for confidential knowledge will see this reply");
  await reply.fill("Off the record: they pay late.");
  await page.keyboard.press("Enter");
  await visible("Is there anything about their terms");
  const replies = requests("POST", "/v1/interviews/iv-1/reply").map((r) => r.body);
  assert.deepEqual(replies, [
    { text: "They pay in 30 days.", language: "en", confidential: false },
    { text: "Off the record: they pay late.", language: "en", confidential: true },
  ]);
  assert.ok((await page.locator('[aria-label="Saved"]').count()) >= 2, "a Saved tick per reply");
  assert.equal(await page.locator('[aria-label="Confidential"]:not(button)').count() >= 1, true);
  await button("Finish").click();
  await visible("Thanks. What you said is being added to what the company knows.");
  assert.equal(requests("POST", "/v1/interviews/iv-1/complete").length, 1);
  await button("New interview").click();
  await button("Start interview").waitFor({ state: "visible" });
});

// --- Interview work on the queue (spec 0062) -------------------------------------------------------
async function startContoso() {
  await signIn("ann-token");
  await nav("Interviews");
  await field(page, "Topic").fill("Contoso payments");
  await button("Start interview").click();
  await visible("how does Contoso usually pay its invoices");
}
const sendReply = async (t) => {
  await field(page, "Your reply").fill(t);
  await page.keyboard.press("Enter");
};
/** Where `a` and `b` stand in the page text, to check their order. */
const order = async (a, b) => {
  const t = await body();
  return [t.indexOf(a), t.indexOf(b)];
};

test("ui_interview_working_shows_the_reply_at_once_then_the_next_question_when_done", async () => {
  await startContoso();
  mock.state.ivwork.hold = true;
  await sendReply("They pay in 30 days.");
  // The reply is on screen and saved while the interviewer is still working on it.
  await visible("They pay in 30 days.");
  await visible("Saved");
  await visible("The interviewer is reading your reply");
  assert.ok(!(await body()).includes("When a payment is late"), "the next question came before the work was done");
  // The reply went out once and the client looks at the interview, asking the server to hold the request.
  assert.equal(requests("POST", "/v1/interviews/iv-1/reply").length, 1);
  await until(() => mock.log.some((r) => r.method === "GET" && /^\/v1\/interviews\/iv-1\?wait=\d+$/.test(r.path)), "a poll with wait");
  // It is done: the question appears and the working line goes away.
  mock.finishInterviewWork();
  await visible("When a payment is late");
  await until(async () => !(await body()).includes("The interviewer is reading your reply"), "the working line to go");
  assert.equal(requests("POST", "/v1/interviews/iv-1/reply").length, 1, "the reply was sent again");
});

test("ui_interview_a_200_answer_needs_no_polling", async () => {
  await startContoso();
  mock.state.ivwork.sync = true;
  await sendReply("They pay in 30 days.");
  await visible("When a payment is late");
  assert.ok(!(await body()).includes("The interviewer is reading"), "a working line for an answer that was already there");
  assert.equal(mock.log.filter((r) => r.method === "GET" && r.path.startsWith("/v1/interviews/iv-1")).length, 0, "polled for work that was done");
});

test("ui_interview_two_quick_replies_are_answered_in_order", async () => {
  await startContoso();
  mock.state.ivwork.hold = true;
  await sendReply("They pay in 30 days.");
  await visible("Saved");
  await sendReply("Mostly by bank transfer.");
  await visible("The interviewer is reading your 2 replies");
  mock.finishInterviewWork();
  await visible("Is there anything about their terms");
  const [a, b] = await order("They pay in 30 days.", "When a payment is late");
  const [c, d] = await order("Mostly by bank transfer.", "Is there anything about their terms");
  assert.ok(a >= 0 && a < b && b < c && c < d, `out of order: ${[a, b, c, d]}`);
  assert.equal(requests("POST", "/v1/interviews/iv-1/reply").length, 2);
});

test("ui_interview_failed_keeps_the_reply_and_retry_brings_the_question", async () => {
  await startContoso();
  mock.state.ivwork.hold = true;
  mock.state.ivwork.fail = true;
  await sendReply("They pay in 30 days.");
  await visible("The interviewer is reading your reply");
  mock.finishInterviewWork();
  await visible("The interviewer could not continue");
  await visible("Your replies are saved");
  await button("Try again").waitFor({ state: "visible" });
  assert.ok((await body()).includes("They pay in 30 days."), "the reply is gone");
  assert.ok(!(await body()).includes("The interviewer is reading your reply"), "working and failed at once");
  // The model is back; one press queues the work again.
  mock.state.ivwork.fail = false;
  await button("Try again").click();
  await visible("When a payment is late");
  assert.equal(requests("POST", "/v1/interviews/iv-1/retry").length, 1);
  await until(async () => !(await body()).includes("The interviewer could not continue"), "the failed card to go");
  assert.equal(requests("POST", "/v1/interviews/iv-1/reply").length, 1, "retry sent the reply again");
});

test("ui_interview_finish_waits_for_the_work_then_shows_it_finished", async () => {
  await startContoso();
  await sendReply("They pay in 30 days.");
  await visible("When a payment is late");
  mock.state.ivwork.hold = true;
  await button("Finish").click();
  await visible("Finishing up");
  // While finishing there is no composer and no second Finish.
  assert.equal(await field(page, "Your reply").count(), 0, "a composer while finishing");
  assert.equal(await button("Finish").count(), 0);
  assert.ok(!(await body()).includes("Interview finished"), "finished before the work was done");
  mock.finishInterviewWork();
  await visible("Thanks. What you said is being added to what the company knows.");
  assert.equal(requests("POST", "/v1/interviews/iv-1/complete").length, 1);
});

test("ui_interview_picked_up_again_while_its_work_runs_follows_it_to_the_end", async () => {
  await signIn("ann-token");
  mock.state.ivwork.hold = true;
  // The person replied from another window: the work is still running.
  mock.state.ivs["iv-act"].transcript.push({ speaker: "interviewee", text: "The purchasing lead signs off." });
  mock.state.ivs["iv-act"].work = { state: "running", pending: 1, error: null };
  await nav("Interviews");
  await button("Resume Supplier onboarding").click();
  await visible("Your 3 earlier replies are saved");
  await visible("The purchasing lead signs off.");
  await visible("The interviewer is reading your reply");
  mock.finishInterviewWork();
  await visible("And what happens after that?");
  assert.equal(requests("POST", "/v1/interviews/iv-act/reply").length, 0);
});

test("ui_enter_during_ime_composition_does_not_submit", async () => {
  await signIn("ann-token");
  await nav("Interviews");
  await field(page, "Topic").fill("Contoso payments");
  await button("Start interview").click();
  await visible("how does Contoso usually pay its invoices");
  const input = field(page, "Your reply");
  await input.click();
  const cdp = await ctx.newCDPSession(page);
  await cdp.send("Input.imeSetComposition", { text: "ni", selectionStart: 2, selectionEnd: 2 });
  await page.keyboard.press("Enter"); // the key that confirms a candidate, not a submit
  await page.waitForTimeout(300);
  assert.equal(requests("POST", "/v1/interviews/iv-1/reply").length, 0, "submitted during composition");
  await cdp.send("Input.insertText", { text: "你好" });
  await page.waitForTimeout(300); // let the composition-end settle (outside the guard window)
  await page.keyboard.press("Enter");
  await visible("When a payment is late");
  assert.equal(requests("POST", "/v1/interviews/iv-1/reply")[0].body.text, "你好");
});

test("ui_conflict_resolve_two_step_confirm", async () => {
  await signIn("lea-token");
  await nav("Conflicts");
  await visible("Contoso pays net 30.");
  await visible("Contoso pays net 60.");
  await button("Winner: Contoso pays net 30.").click();
  assert.equal(requests("POST", "/v1/conflicts/conflict-1/resolve").length, 0, "resolved without the confirm step");
  await field(page, "Note").fill("The signed contract says net 30.");
  await button("Confirm").click();
  await visible("Resolved: Contoso payment terms disagree");
  const r = requests("POST", "/v1/conflicts/conflict-1/resolve");
  assert.equal(r.length, 1);
  assert.deepEqual(r[0].body, { winner: "claim-a", note: "The signed contract says net 30." });
  await visible("No open conflicts.");
});

test("ui_conflict_both_can_be_true_sends_null_winner", async () => {
  await signIn("lea-token");
  await nav("Conflicts");
  await button("Both can be true: Contoso payment terms disagree").click();
  await field(page, "Note").fill("Different customers.");
  await button("Confirm").click();
  await visible("Resolved: Contoso payment terms disagree");
  assert.deepEqual(requests("POST", "/v1/conflicts/conflict-1/resolve")[0].body, { winner: null, note: "Different customers." });
});

test("ui_withdrawn_conflict_says_a_side_was_withdrawn", async () => {
  mock.addWithdrawnConflict();
  await signIn("lea-token");
  await nav("Conflicts");
  await visible("Closed: a side was withdrawn");
  const t = await body();
  assert.ok(!t.includes("Dismissed"), "a withdrawn conflict must not read as dismissed");
  assert.ok(!/resolved by|decided by/i.test(t), "no resolver is named");
  await visible("Northwind ships on Fridays.");
  // The open conflict is still decided as before, and the closed one has no buttons.
  await visible("Contoso pays net 30.");
  assert.equal(await button("Winner: Northwind ships on Fridays.").count(), 0);
  assert.ok(requests("GET", "/v1/conflicts?include=closed&limit=50").length >= 1);
});

test("ui_api_error_is_shown_not_swallowed", async () => {
  await signIn("ann-token"); // a member: resolving needs a lead
  await nav("Conflicts");
  await button("Winner: Contoso pays net 30.").click();
  await button("Confirm").click();
  await visible("not permitted (forbidden, HTTP 403)");
  await visible("Only a lead or the owner of this area decides this.");
  assert.ok(!(await body()).includes("Resolved:"));
});

test("ui_ontology_diff_and_merge", async () => {
  await signIn("lea-token");
  await nav("Ontology");
  await visible("A proposed change is waiting for review");
  for (const n of ["Customer", "Contract", "Product", "Person", "Supplier"]) await visible(n);
  await button("Review ontology/add-renewal").click();
  await visible("+ type Renewal: A scheduled renewal of a contract");
  await visible("- type Legacy");
  assert.ok(page.url().endsWith("/ontology?branch=ontology%2Fadd-renewal"), page.url());
  await button("Merge ontology/add-renewal").click();
  await visible("Merged ontology/add-renewal: fast_forward (commit c-merged).");
  await page.getByText("Renewal", { exact: true }).first().waitFor({ state: "visible" }); // a row of the ontology tree
  assert.equal(requests("POST", "/v1/branches/ontology/add-renewal/merge").length, 1);
});

test("ui_ontology_propose_form", async () => {
  await signIn("lea-token");
  await nav("Ontology");
  await button("Propose a change").click();
  await field(page, "Transcript").fill("We sell to companies and sign contracts.");
  await field(page, "Slug").fill("second");
  await button("Propose ontology").click();
  await visible("Proposed branch ontology/second.");
  assert.deepEqual(requests("POST", "/v1/ontology/proposals")[0].body, {
    transcript: "We sell to companies and sign contracts.", slug: "second",
  });
  await visible("Branch ontology/second");
});

test("ui_ledger_lists_commits", async () => {
  await signIn("lea-token");
  await nav("Ledger");
  await visible("Recorded 3 statements from the onboarding interview");
  await visible("Interview iv-1");
  await visible("ontologist");
  await visible("salesforce");
  await visible("3 min ago");
  assert.equal(requests("GET", "/v1/ledger?limit=200").length, 1);
});

test("ui_ledger_and_questions_are_virtualised", async () => {
  await signIn("lea-token");
  await nav("Open questions");
  await visible("What are Fabrikam's payment terms?");
  await visible("From a disagreement");
  const count = await page.evaluate(() => document.querySelectorAll("*").length);
  assert.ok(count < 2500, `2000 questions made ${count} DOM nodes`);
  await nav("Ledger");
  await visible("Recorded 3 statements");
  const count2 = await page.evaluate(() => document.querySelectorAll("*").length);
  assert.ok(count2 < 2500, `200 ledger rows made ${count2} DOM nodes`);
});

test("ui_answer_this_starts_an_interview", async () => {
  await signIn("ann-token");
  await nav("Open questions");
  await button("Answer this: Who owns the Meridian renewal?").click();
  await visible("how does Contoso usually pay its invoices");
  assert.equal(requests("POST", "/v1/interviews")[0].body.topic, "Who owns the Meridian renewal?");
  assert.equal(new URL(page.url()).pathname, "/interview");
});

test("ui_deep_link_survives_navigation", async () => {
  await signIn("ann-token");
  await nav("Conflicts");
  await visible("Contoso pays net 30.");
  assert.equal(new URL(page.url()).pathname, "/conflicts");
  await nav("Ask");
  assert.equal(new URL(page.url()).pathname, "/ask");
  await page.goBack();
  await visible("Contoso pays net 30."); // the Conflicts screen again
  assert.equal(new URL(page.url()).pathname, "/conflicts");
  await page.goForward();
  await composer().waitFor({ state: "visible" });
  assert.equal(new URL(page.url()).pathname, "/ask");
  // A reload needs a new sign-in, then lands on the same screen.
  await nav("Ledger");
  await page.reload();
  await field(page, "Dev token").waitFor({ state: "visible" });
  await field(page, "Dev token").fill("lea-token");
  await page.getByRole("button", { name: "Sign in" }).click();
  await visible("Recorded 3 statements");
  assert.equal(new URL(page.url()).pathname, "/ledger");
  // Opening a deep link directly, with a branch in the query.
  const p2 = await ctx.newPage();
  p2.setDefaultTimeout(LONG);
  await p2.goto(mock.url + "/ontology?branch=ontology%2Fadd-renewal");
  await field(p2, "Dev token").fill("lea-token");
  await p2.getByRole("button", { name: "Sign in" }).click();
  await p2.getByText("+ type Renewal: A scheduled renewal of a contract").first().waitFor({ state: "visible" });
});

test("ui_keyboard_only_ask_and_open_evidence", async () => {
  await page.goto(mock.url + "/");
  await field(page, "Dev token").focus();
  await page.keyboard.type("ann-token");
  await page.keyboard.press("Enter");
  await button("New question").waitFor({ state: "visible" });
  mock.releaseAsk();
  await page.keyboard.press("Escape"); // leave any field, then "/" goes to the composer
  await page.keyboard.press("/");
  await until(() => page.evaluate(() => document.activeElement?.getAttribute("aria-label") === "Question"), "the composer to take focus");
  await page.keyboard.type(Q.default);
  await page.keyboard.press("Enter");
  await visible("Northwind has 42 active customers");
  const chip = button("Citation 1");
  await chip.focus();
  await page.keyboard.press("Enter");
  await page.getByRole("region", { name: "Evidence" }).waitFor({ state: "visible" });
  await page.keyboard.press("Escape");
  await page.getByRole("region", { name: "Evidence" }).waitFor({ state: "hidden" });
  assert.equal(askPaths().length, 1);
});

test("ui_mobile_layout_sidebar_overlay_and_evidence_sheet", async () => {
  const phone = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true });
  const pg = await phone.newPage();
  pg.setDefaultTimeout(LONG);
  mock.releaseAsk();
  await signIn("ann-token", "/", pg);
  assert.equal(await button("New question", pg).count(), 1); // the top bar's
  await button("More", pg).click();
  await button("Sign out", pg).waitFor({ state: "visible" });
  await button("Open questions", pg).click();
  await button("Sign out", pg).waitFor({ state: "hidden" });
  await button("Ask", pg).click();
  await ask(Q.default, pg);
  await pg.getByText("Northwind has 42 active customers").first().waitFor({ state: "visible" });
  await button("Citation 1", pg).click();
  const panel = pg.getByRole("region", { name: "Evidence" });
  await panel.waitFor({ state: "visible" });
  const box = await panel.boundingBox();
  assert.ok(box.width <= 391 && box.width > 300, `sheet width ${box.width}`);
  assert.ok(await pg.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), "horizontal overflow");
  await phone.close();
});

test("ui_dark_mode_tokens_applied", async () => {
  const dark = await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2, colorScheme: "dark" });
  const pg = await dark.newPage();
  pg.setDefaultTimeout(LONG);
  await signIn("ann-token", "/", pg);
  const found = await pg.evaluate(() => {
    const bg = new Set(), fg = new Set();
    for (const el of document.querySelectorAll("*")) {
      const cs = getComputedStyle(el);
      bg.add(cs.backgroundColor);
      fg.add(cs.color);
    }
    return { bg: [...bg], fg: [...fg] };
  });
  // The default look is Iron Rain (spec 0210): its dark background, card and text.
  assert.ok(found.bg.includes("rgb(9, 9, 10)"), `page bg missing: ${found.bg}`);
  assert.ok(found.bg.includes("rgb(17, 16, 19)"), "surface missing");
  assert.ok(found.fg.includes("rgb(240, 236, 226)"), `text colour missing: ${found.fg}`);
  assert.ok(!found.bg.includes("rgb(250, 250, 247)"), "light page colour in dark mode");
  assert.ok(!found.bg.includes("rgb(8, 8, 12)"), "the Glass page colour under Iron Rain");
  await dark.close();
});

// ---------------------------------------------------------------------------------------
// Spec 0033 part B: threads on the server, the learning loop, memory, sharing.

const threadPath = () => new URL(page.url()).pathname;
const recent = (title, pg = page) => button(`Recent: ${title}`, pg);
const panelOf = (pg = page) => pg.getByRole("region", { name: "Evidence" });

test("ui_threads_come_from_server_and_reload_restores", async () => {
  await signIn("ann-token");
  assert.ok(requests("GET", "/v1/threads").length >= 1, "the sidebar did not ask the server for threads");
  for (const t of ["Contoso renewal terms", "Meridian renewal pricing", "How we onboard new customers", "Frozen range suppliers"]) {
    await recent(t).waitFor({ state: "visible" });
  }
  // A thread shared with Ann carries a marker; her own unshared ones do not.
  const shared = await recent("Meridian renewal pricing").evaluate((el) => el.getAttribute("aria-description") ?? "");
  const own = await recent("Frozen range suppliers").evaluate((el) => el.getAttribute("aria-description") ?? "");
  assert.match(shared, /Shared/);
  assert.equal(own, "");
  await recent("How we onboard new customers").click();
  await visible("Northwind has 42 active customers");
  assert.equal(threadPath(), "/t/t-onboarding");
  assert.ok(requests("GET", "/v1/threads/t-onboarding").length >= 1);
  // A reload needs a new sign-in, then restores the conversation from the server.
  await page.reload();
  await field(page, "Dev token").waitFor({ state: "visible" });
  await field(page, "Dev token").fill("ann-token");
  await page.getByRole("button", { name: "Sign in" }).click();
  await visible("Northwind has 42 active customers");
  assert.equal(threadPath(), "/t/t-onboarding");
});

test("ui_thread_not_visible_to_outsider_is_not_available", async () => {
  // Lea is an admin and not in the thread: for her it does not exist.
  await signIn("lea-token", "/t/t-contoso");
  await visible("This conversation isn't available");
  assert.ok(!(await body()).includes("Contoso has been a customer"));
  await button("New question", page).first().click();
  await visible("What would you like to know, Lea?");
});

test("ui_first_question_creates_thread_and_follow_up_is_read_in_context", async () => {
  await signIn("ann-token");
  mock.releaseAsk();
  await ask(Q.contoso);
  await visible("Contoso has been a customer since 2019");
  await until(() => /^\/t\/t-/.test(threadPath()), "the address to become the thread's");
  await ask(Q.followUp);
  await visible("Read as: What is Contoso's rebate?");
  await visible("Contoso earns a 3% volume rebate");
  await until(() => recent("What do we know about Contoso?").count().then((n) => n === 1), "the new thread in Recent");
  assert.equal(mock.state.threads.at(-1).turns.length, 2);
});

test("ui_noted_turn_says_ill_remember_and_links_to_memory", async () => {
  await signIn("ann-token");
  mock.releaseAsk();
  await ask(Q.preference);
  await visible("I'll remember that.");
  assert.ok(mock.state.memories.some((m) => m.text === "Runs renewals."));
  await button("See it in Memory").click();
  assert.equal(threadPath(), "/memory");
  await visible("Runs renewals.");
});

test("ui_noted_turn_with_memory_off_is_just_the_acknowledgement", async () => {
  await signIn("ann-token");
  mock.releaseAsk();
  await nav("Memory");
  await page.getByRole("switch", { name: "Remember things about me" }).click();
  await until(() => mock.state.memoryEnabled === false, "the switch to reach the server");
  await nav("Ask");
  await ask(Q.preference);
  await visible("Got it, I will keep that in mind.");
  await page.waitForTimeout(600);
  assert.ok(!(await body()).includes("I'll remember that."));
  assert.ok(!mock.state.memories.some((m) => m.text === "Runs renewals."));
});

test("ui_capture_offer_save_confidential_and_dismiss", async () => {
  await signIn("ann-token");
  mock.releaseAsk();
  await ask(Q.statement);
  await visible("Save this to company knowledge?");
  await visible(Q.statement);
  assert.equal(mock.state.threads.at(-1).turns.at(-1).capture.status, "offered", "nothing is saved until the person says so");
  await button("Save as confidential").click();
  await visible("Only people cleared for confidential knowledge will see this.");
  await button("Save").click();
  await visible("Saved. It will be checked against what's already known.");
  const save = mock.log.find((r) => /^\/v1\/captures\/[^/]+\/save$/.test(r.path));
  assert.deepEqual(save.body, { confidential: true });
  // A second statement is dismissed instead.
  await ask(Q.statement);
  await button("Dismiss").waitFor({ state: "visible" });
  await button("Dismiss").click();
  await until(async () => (await button("Dismiss").count()) === 0, "the card to go");
  assert.equal(mock.log.filter((r) => /\/dismiss$/.test(r.path)).length, 1);
  assert.equal(await page.getByRole("dialog").count(), 0, "a dialog opened");
});

test("ui_capture_offer_is_restored_on_reload_of_a_thread", async () => {
  await signIn("ann-token", "/t/t-contoso");
  await visible("Save this to company knowledge?");
  await button("Save").click();
  await visible("Saved. It will be checked against what's already known.");
  assert.equal(mock.log.filter((r) => r.path === "/v1/captures/cap-seed/save").length, 1);
});

test("ui_this_is_wrong_on_source_card_and_in_evidence_panel", async () => {
  await signIn("ann-token");
  mock.releaseAsk();
  await ask(Q.payment);
  await visible("People disagree about this");
  await button("This is wrong: source 1").click();
  assert.equal(await page.getByRole("dialog").count(), 0, "a dialog opened");
  const submit = button("Submit correction of source 1");
  await submit.waitFor({ state: "visible" });
  assert.equal(await submit.isDisabled(), true, "Submit enabled with nothing written");
  await field(page, "What is right instead of source 1").fill("Contoso pays net 45 since the 2026 renewal.");
  await button("Correction for source 1 is confidential").click();
  await submit.click();
  await visible("Thanks. This is now an open disagreement for the owner to settle.");
  assert.deepEqual(mock.state.corrections[0], {
    turn: mock.state.threads.at(-1).turns.at(-1).id,
    claim: "claim-a",
    correction: "Contoso pays net 45 since the 2026 renewal.",
    confidential: true,
  });
  // The same from the evidence panel.
  await button("Citation 2").click();
  const panel = panelOf();
  await panel.waitFor({ state: "visible" });
  await button("This is wrong: source 2, in the evidence panel").click();
  await field(page, "What is right instead of source 2").fill("Net 60 only applies to Fabrikam.");
  await button("Submit correction of source 2").click();
  await until(() => mock.state.corrections.length === 2, "the second correction");
  assert.equal(mock.state.corrections[1].claim, "claim-b");
  assert.equal(mock.state.corrections[1].confidential, false);
  await until(async () => (await panel.innerText()).includes("Thanks. This is now an open disagreement"), "thanks in the panel");
});

test("ui_helpful_and_not_helpful_with_optional_comment", async () => {
  await signIn("ann-token");
  mock.releaseAsk();
  await ask(Q.default);
  await visible("Northwind has 42 active customers");
  await button("Helpful").click();
  await until(() => mock.state.ratings.length === 1, "the rating");
  assert.equal(mock.state.ratings[0].rating, "helpful");
  assert.equal(await field(page, "Comment on this answer").count(), 0, "a comment box for a helpful rating");
  await button("Not helpful").click();
  await field(page, "Comment on this answer").waitFor({ state: "visible" });
  await field(page, "Comment on this answer").fill("It left out the regional split.");
  await button("Send comment").click();
  await visible("Thanks, that helps.");
  assert.deepEqual(mock.state.ratings.at(-1), {
    turn: mock.state.threads.at(-1).turns.at(-1).id,
    rating: "not_helpful",
    comment: "It left out the regional split.",
  });
});

test("ui_share_panel_search_add_and_remove", async () => {
  await signIn("ann-token");
  await recent("Contoso renewal terms").click();
  await visible("Shared with 2 people");
  await button("Share").click();
  await visible("Share this conversation");
  const text = async () => page.evaluate(() => document.body.innerText);
  await visible("Ben Okafor");
  await visible("Mara Lindqvist");
  assert.match(await text(), /Participant/);
  assert.match(await text(), /Viewer/);
  await field(page, "Search people").fill("sam");
  await button("Add Sam Ortega as viewer").waitFor({ state: "visible" });
  await until(async () => !(await text()).includes("Priya Nair"), "the search to filter");
  await button("Add Sam Ortega as viewer").click();
  await until(() => mock.state.threads[0].members["person-sam"] === "viewer", "the share");
  assert.deepEqual(requests("PUT", "/v1/threads/t-contoso/people/person-sam")[0].body, { role: "viewer" });
  await visible("Shared with 3 people");
  await button("Remove Mara Lindqvist").click();
  await until(() => !("person-mara" in mock.state.threads[0].members), "the removal");
  assert.equal(requests("DELETE", "/v1/threads/t-contoso/people/person-mara").length, 1);
  await field(page, "Search people").fill("priya");
  await button("Add Priya Nair as participant").click();
  assert.deepEqual(requests("PUT", "/v1/threads/t-contoso/people/person-priya")[0].body, { role: "participant" });
  await page.keyboard.press("Escape");
  await until(async () => (await button("Add Priya Nair as participant").count()) === 0, "the panel to close");
});

test("ui_hidden_turn_and_viewer_has_no_composer", async () => {
  await signIn("ann-token");
  await recent("Meridian renewal pricing").click();
  await visible("Meridian's renewal is due on 31 January");
  await visible("You don't have access to this answer");
  await visible("Asked by Ben Okafor");
  await visible("Meridian takes deliveries on Tuesdays and Fridays");
  const b = await body();
  assert.ok(!b.includes("What did we offer Meridian"), "a hidden question leaked");
  assert.ok(!b.includes("9% rebate"), "a hidden answer leaked");
  await visible("You can read this conversation but not ask in it.");
  assert.equal(await composer().count(), 0, "a viewer has a composer");
  assert.equal(await button("Helpful").count(), 0, "a viewer can rate");
  assert.equal(await button("This is wrong: source 1").count(), 0, "a viewer can correct");
  await button("People").click();
  await visible("Only the person who started this conversation can change who is in it.");
  assert.equal(await field(page, "Search people").count(), 0, "a viewer can search to share");
});

test("ui_thread_rename_and_delete_with_confirm_owner_only", async () => {
  await signIn("ann-token");
  await recent("Contoso renewal terms").click();
  await button("Conversation menu").click();
  await page.getByText("Rename", { exact: true }).first().click();
  await field(page, "Conversation title").fill("Contoso January renewal");
  await button("Save title").click();
  await recent("Contoso January renewal").waitFor({ state: "visible" });
  assert.deepEqual(requests("PATCH", "/v1/threads/t-contoso")[0].body, { title: "Contoso January renewal" });
  // Delete takes two steps; "Keep" backs out.
  await button("Conversation menu").click();
  await page.getByText("Delete conversation", { exact: true }).first().click();
  await visible("Delete this conversation?");
  await button("Keep conversation").click();
  assert.equal(requests("DELETE", "/v1/threads/t-contoso").length, 0);
  await button("Conversation menu").click();
  await page.getByText("Delete conversation", { exact: true }).first().click();
  await button("Confirm delete conversation").click();
  await until(() => requests("DELETE", "/v1/threads/t-contoso").length === 1, "the delete");
  await until(async () => (await recent("Contoso January renewal").count()) === 0, "the row to go");
  assert.equal(threadPath(), "/ask");
  // A thread shared with Ann by someone else offers neither.
  await recent("Meridian renewal pricing").click();
  await visible("Meridian's renewal is due on 31 January");
  assert.equal(await button("Conversation menu").count(), 0, "a non-owner is offered rename and delete");
});

test("ui_memory_page_groups_edits_deletes_adds_and_switches", async () => {
  await signIn("ann-token");
  await nav("Memory");
  await visible("Remember things about me");
  await visible("Only you can see these notes.");
  for (const k of ["About you", "How you like answers", "What you're working on"]) await visible(k);
  await visible("Wants short answers with the number first.");
  // Edit.
  await button("Edit memory: Prefers amounts in US dollars.").click();
  await field(page, "Edit memory").focus();
  await page.keyboard.press("ControlOrMeta+A");
  await page.keyboard.insertText("Prefers amounts in euros.");
  await button("Save memory").click();
  await visible("Prefers amounts in euros.");
  assert.deepEqual(requests("PATCH", "/v1/memory/mem-3")[0].body, { text: "Prefers amounts in euros." });
  // Delete takes two steps.
  await button("Delete memory: Reviewing the frozen range suppliers this quarter.").click();
  assert.equal(requests("DELETE", "/v1/memory/mem-5").length, 0, "deleted without a second step");
  await button("Confirm delete: Reviewing the frozen range suppliers this quarter.").click();
  await until(async () => !(await body()).includes("Reviewing the frozen range"), "the row to go");
  assert.equal(requests("DELETE", "/v1/memory/mem-5").length, 1);
  // Add by hand.
  await button("Add a memory").click();
  await button("Kind: What you're working on").click();
  await field(page, "New memory").fill("Closing the Fabrikam renewal in March.");
  await button("Save new memory").click();
  await visible("Closing the Fabrikam renewal in March.");
  assert.deepEqual(requests("POST", "/v1/memory")[0].body, { kind: "working_context", text: "Closing the Fabrikam renewal in March." });
  // The switch.
  const sw = page.getByRole("switch", { name: "Remember things about me" });
  assert.equal(await sw.getAttribute("aria-checked"), "true");
  await sw.click();
  await until(() => mock.state.memoryEnabled === false, "the switch to reach the server");
  assert.deepEqual(requests("PUT", "/v1/memory/settings")[0].body, { enabled: false });
  await visible("Off");
  await visible("What is already here stays until you delete it.");
});

test("ui_nav_uses_can_not_a_403", async () => {
  await signIn("lea-token");
  const d = await button("Ledger").evaluate((el) => el.getAttribute("aria-description") ?? "");
  assert.ok(!/Restricted/.test(d), "an admin's Ledger row is locked");
  await nav("Ledger");
  await visible("Recorded 3 statements from the onboarding interview");
});

test("ui_mobile_capture_offer_and_share_sheet", async () => {
  const phone = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true });
  const pg = await phone.newPage();
  pg.setDefaultTimeout(LONG);
  mock.releaseAsk();
  await signIn("ann-token", "/", pg);
  await ask(Q.statement, pg);
  await pg.getByText("Save this to company knowledge?").first().waitFor({ state: "visible" });
  assert.ok(await pg.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), "horizontal overflow");
  const save = await button("Save", pg).boundingBox();
  assert.ok(save.x >= 0 && save.x + save.width <= 390, "Save is off screen");
  await button("More", pg).click();
  await recent("Contoso renewal terms", pg).click();
  await pg.getByText("Shared with 2 people").first().waitFor({ state: "visible" });
  await button("Share", pg).click();
  await pg.getByText("Share this conversation").first().waitFor({ state: "visible" });
  const sheet = await pg.getByText("Share this conversation").first().boundingBox();
  assert.ok(sheet.y > 300, `not a bottom sheet: ${sheet.y}`);
  await phone.close();
});

// --- Settings > Models (spec 0038) ----------------------------------------------------------
const FAKE_KEY = "fake-key-for-tests-0001"; // never a real-looking provider key
const openSettings = async (pg = page) => {
  await pg.getByRole("button", { name: /^Account menu for/ }).click();
  await pg.getByRole("menuitem", { name: "Settings" }).click();
  await pg.getByText("Provider examples").first().waitFor({ state: "visible" });
};
const preset = (name, pg = page) => pg.getByRole("radio", { name, exact: true });
const settingsRequests = (method) => mock.log.filter((r) => r.method === method && r.path === "/v1/settings/models");
const noKeyOnPage = async (pg = page) => {
  const seen = await pg.evaluate(() =>
    document.body.innerText + [...document.querySelectorAll("input,textarea")].map((i) => i.value).join("\n"));
  assert.ok(!seen.includes(FAKE_KEY), "the key is on the page");
};
const apiKeyField = (pg = page) => field(pg, "API key");

test("ui_settings_models_presets_render_with_evaluations", async () => {
  await signIn("lea-token");
  await openSettings();
  await visible("Choose which model answers your team's questions");
  // The current model: the server default, not evaluated.
  await visible("The server's default.");
  for (const n of ["Anthropic", "OpenAI", "Z.ai", "Self-hosted", "Custom"]) await preset(n).waitFor({ state: "visible" });
  // What was run, said exactly.
  await visible("Evaluated by us: 3 of 3 runs fully passed, 33 checks, about 5 minutes per run, 2 Dec 2026");
  await visible("Evaluated by us: 2 of 3 runs fully passed, 97 of 99 checks passed, about 5 minutes per run, 2 Dec 2026");
  const all = await body();
  // Anthropic, Self-hosted and Custom have no entry; the current model (Anthropic) says it once more.
  assert.equal((all.match(/Not evaluated by us yet/g) ?? []).length, 4);
  assert.ok(!/recommended by/i.test(all) && !/guarantee/i.test(all), "the wording implies more than a result");
  // "Recommended" only on the preset the server marks as the default.
  assert.equal((all.match(/Recommended/g) ?? []).length, 1);
  const anthropic = await preset("Anthropic").innerText();
  assert.ok(anthropic.includes("Recommended") && anthropic.includes("claude-fable-5-2"), anthropic);
  assert.ok(!(await preset("OpenAI").innerText()).includes("Recommended"));
  assert.equal(requests("GET", "/v1/settings/models").length, 1);
  assert.equal(requests("GET", "/v1/models/current").length, 1);
});

test("ui_settings_models_choose_test_and_save", async () => {
  await signIn("lea-token", "/settings/models");
  await preset("OpenAI").click();
  assert.equal(await field(page, "Model").inputValue(), "gpt-6.2-astra");
  await visible("https://api.openai.com");
  // The key field is a password field and never prefilled.
  assert.equal(await apiKeyField().getAttribute("type"), "password");
  assert.equal(await apiKeyField().inputValue(), "");
  assert.ok(await button("Save").isDisabled(), "Save is enabled before any test");
  assert.ok(await button("Test connection").isDisabled(), "a test without a key");
  await apiKeyField().fill(FAKE_KEY);
  await button("Test connection").click();
  await visible("Responded in 820 ms with structured output");
  assert.deepEqual(mock.state.models.testBodies.at(-1), { preset: "openai", model: "gpt-6.2-astra", api_key: FAKE_KEY });
  assert.ok(await button("Save").isEnabled(), "Save stays disabled after a good test");
  assert.equal(settingsRequests("PUT").length, 0, "the test stored something");
  // Changing what was tested makes the result stale.
  await field(page, "Model").fill("gpt-6.2-astra-mini");
  await until(async () => !(await body()).includes("Responded in 820 ms"), "the stale result to go");
  assert.ok(await button("Save").isDisabled());
  await field(page, "Model").fill("gpt-6.2-astra");
  await button("Test connection").click();
  await visible("Responded in 820 ms with structured output");
  await button("Save").click();
  await visible("Saved. Answers now come from gpt-6.2-astra.");
  assert.deepEqual(settingsRequests("PUT")[0].body, { preset: "openai", model: "gpt-6.2-astra", covered_by_agreement: false, api_key: FAKE_KEY });
  // The key is cleared and never echoed; the saved state says so.
  await visible("A key is saved");
  assert.equal(await apiKeyField().count(), 0, "the key field is still there");
  await noKeyOnPage();
  await visible("Evaluated by us: 3 of 3 runs fully passed, 33 checks"); // the current model card
  assert.ok((await preset("OpenAI").innerText()).includes("In use"));
});

test("ui_settings_models_each_test_failure_says_why_and_save_without_testing", async () => {
  await signIn("lea-token", "/settings/models");
  await preset("Z.ai").click();
  await apiKeyField().fill(FAKE_KEY);
  const sentences = {
    unauthorized: "The provider did not accept the key.",
    not_found: "The provider does not know this model or address.",
    rate_limited: "The provider is limiting requests right now.",
    unreachable: "The server could not reach the provider.",
    bad_response: "The provider answered, but not in a form we could read.",
  };
  for (const [kind, sentence] of Object.entries(sentences)) {
    mock.state.models.testPlan.push(kind);
    await button("Test connection").click();
    await visible(sentence);
    assert.ok(await button("Save").isDisabled(), `Save enabled after ${kind}`);
    assert.ok(!(await body()).includes(kind), `the raw kind "${kind}" is shown`);
  }
  mock.state.models.testPlan.push("http_429");
  await button("Test connection").click();
  await visible("The test was run a moment ago.");
  mock.state.models.testPlan.push("plain");
  await button("Test connection").click();
  await visible("but not with structured output");
  assert.ok(await button("Save").isDisabled(), "a model without structured output can be saved after a test");
  // For a server that cannot reach the provider: save without testing.
  await button("Save without testing").click();
  await visible("Saved. Answers now come from glm-5.4.");
  assert.equal(settingsRequests("PUT").length, 1);
});

test("ui_settings_models_saved_key_is_never_shown_and_replace_works", async () => {
  mock.state.models.settings = { preset: "openai", base_url: "https://api.openai.com", model: "gpt-6.2-astra", covered_by_agreement: false, updated_at: "2026-12-02T09:00:00Z", updated_by: "person-lea" };
  mock.state.models.keySet = true;
  await signIn("lea-token", "/settings/models");
  await visible("Chosen by your workspace admins.");
  await preset("OpenAI").click();
  await visible("A key is saved");
  assert.equal(await apiKeyField().count(), 0, "a password field shows while a key is saved");
  // The saved key is for this example only: another example asks for its own.
  await preset("Z.ai").click();
  assert.equal(await apiKeyField().count(), 1);
  assert.ok(!(await body()).includes("A key is saved"));
  await preset("OpenAI").click();
  // Test with the saved key: the request carries no key.
  await button("Test connection").click();
  await visible("Responded in 820 ms with structured output");
  assert.ok(!("api_key" in mock.state.models.testBodies.at(-1)));
  await button("Replace the saved key").click();
  assert.equal(await apiKeyField().inputValue(), "");
  await apiKeyField().fill(FAKE_KEY);
  await button("Save without testing").click();
  await visible("Saved. Answers now come from gpt-6.2-astra.");
  assert.equal(settingsRequests("PUT")[0].body.api_key, FAKE_KEY);
  await noKeyOnPage();
  // A save that does not replace the key leaves api_key out (the server keeps the old one).
  await field(page, "Model").fill("gpt-6.2-astra-2");
  await button("Save without testing").click();
  await until(() => settingsRequests("PUT").length === 2, "the second save");
  assert.ok(!("api_key" in settingsRequests("PUT")[1].body));
  assert.equal(mock.state.models.savedKeys.length, 1);
});

test("ui_settings_models_regulated_tenant_sees_the_rule_and_a_refused_save", async () => {
  mock.state.models.regulated = true;
  await signIn("lea-token", "/settings/models");
  await visible("This workspace is regulated. Only self-hosted models, or providers your organisation has an agreement with, can be used.");
  await preset("OpenAI").click();
  await visible("Regulated workspaces may only use a provider that is covered by an agreement");
  await apiKeyField().fill(FAKE_KEY);
  await button("Save without testing").click();
  await visible("Not permitted in a regulated workspace");
  await visible("Regulated workspaces may only use a self-hosted model or a provider covered by an agreement with your organisation.");
  assert.equal(mock.state.models.settings, null, "a refused save stored something");
  // With the agreement ticked it is allowed.
  await page.getByRole("checkbox", { name: "My organisation has an agreement with this provider" }).click();
  await button("Save without testing").click();
  await visible("Saved. Answers now come from gpt-6.2-astra.");
  assert.equal(settingsRequests("PUT").at(-1).body.covered_by_agreement, true);
  // A model you host yourself needs no agreement.
  await preset("Self-hosted").click();
  assert.equal(await page.getByRole("checkbox").count(), 0);
  await visible("needs no agreement");
  await field(page, "Model").fill("llama-local");
  await field(page, "Base URL").fill("https://models.internal.example/v1");
  await button("Save without testing").click();
  await until(() => settingsRequests("PUT").length === 3, "the self-hosted save");
  assert.deepEqual(settingsRequests("PUT")[2].body, { preset: "self-hosted", model: "llama-local", base_url: "https://models.internal.example/v1" });
});

test("ui_settings_models_reset_to_default_has_a_confirm_step", async () => {
  mock.state.models.settings = { preset: "zai", base_url: "https://api.z.ai/api/coding/paas/v4", model: "glm-5.4", covered_by_agreement: false, updated_at: "2026-12-02T09:00:00Z", updated_by: "person-lea" };
  mock.state.models.keySet = true;
  await signIn("lea-token", "/settings/models");
  await visible("glm-5.4");
  await button("Reset to default").click();
  assert.equal(settingsRequests("DELETE").length, 0, "reset without a second step");
  await button("Keep the current setting").click();
  await button("Reset to default").click();
  await button("Confirm reset to default").click();
  await visible("Back to the server's default model.");
  assert.equal(settingsRequests("DELETE").length, 1);
  assert.equal(mock.state.models.keySet, false);
  assert.equal(await button("Reset to default").count(), 0, "reset is offered with nothing to reset");
  await visible("The server's default.");
});

test("ui_settings_models_member_cannot_see_it", async () => {
  await signIn("ann-token");
  await page.getByRole("button", { name: /^Account menu for/ }).click();
  await page.getByRole("menuitem", { name: "Sign out" }).waitFor({ state: "visible" });
  assert.equal(await page.getByRole("menuitem", { name: "Settings" }).count(), 0, "Settings is offered to a member");
  await page.keyboard.press("Escape");
  const ann = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  const ap = await ann.newPage();
  ap.setDefaultTimeout(LONG);
  await signIn("ann-token", "/settings/models", ap);
  await ap.getByText("This page isn't available").first().waitFor({ state: "visible" });
  assert.equal(requests("GET", "/v1/settings/models").length, 0, "a member asked for the settings");
  await ann.close();
});

test("ui_settings_models_answer_footer_shows_the_model", async () => {
  await signIn("ann-token");
  mock.releaseAsk();
  await ask(Q.default);
  await visible("Medium confidence");
  await visible("Answered with claude-fable-5-2");
  // A turn stored before the field existed shows nothing.
  await recent("How we onboard new customers").click();
  await visible("Northwind has 42 active customers");
  assert.ok(!(await body()).includes("Answered with"), "older turns show a model");
  // After an admin switches, the next answer says so, and the stored turn keeps its own.
  mock.state.models.settings = { preset: "openai", base_url: "https://api.openai.com", model: "gpt-6.2-astra", covered_by_agreement: false, updated_at: "2026-12-02T09:00:00Z", updated_by: "person-lea" };
  await button("New question").click();
  await ask(Q.payment);
  await visible("Answered with gpt-6.2-astra");
});

// ---- Spec 0040: sign-in with OpenID Connect, cookie sessions ------------------------------

/** Opens the app signed out, with the server (mock) set to offer what `auth` says. */
async function signedOut(auth, pg = page) {
  Object.assign(mock.state.auth, auth);
  await pg.goto(mock.url + "/");
}
const providerButton = (pg = page) => button("Continue with Fake ID", pg);
const devField = (pg = page) => field(pg, "Dev token");
const inApp = (pg = page) => button("New question", pg).first().waitFor({ state: "visible" }).catch(() => button("More", pg).waitFor({ state: "visible" }));
/** Presses the provider button and returns the tab the server's login opened. */
async function providerSignIn(pg = page, c = ctx) {
  const popup = c.waitForEvent("page");
  await providerButton(pg).click();
  const tab = await popup;
  tab.setDefaultTimeout(LONG);
  return tab;
}

test("ui_sign_in_offers_only_what_the_server_enables", async () => {
  // Dev token only (what a bare server says): no provider button.
  await signedOut({ oidc: false, devTokens: true });
  await devField().waitFor({ state: "visible" });
  assert.equal(await providerButton().count(), 0);
  // Provider and dev token: both, the provider first.
  await signedOut({ oidc: true, devTokens: true });
  await providerButton().waitFor({ state: "visible" });
  await devField().waitFor({ state: "visible" });
  await visible("or use a development token");
  // Provider only: no token field at all.
  await signedOut({ oidc: true, devTokens: false });
  await providerButton().waitFor({ state: "visible" });
  assert.equal(await devField().count(), 0);
  // Neither: say so, offer nothing.
  await signedOut({ oidc: false, devTokens: false });
  await visible("Sign-in is not set up on this server.");
  assert.equal(await providerButton().count(), 0);
  assert.equal(await devField().count(), 0);
  // The name on the button is the server's.
  await signedOut({ oidc: true, devTokens: false, name: "Okta" });
  await button("Continue with Okta").waitFor({ state: "visible" });
});

test("ui_oidc_sign_in_uses_the_cookie_and_no_token", async () => {
  await signedOut({ oidc: true, devTokens: false, person: "ann-token" });
  await providerButton().waitFor({ state: "visible" });
  const tab = await providerSignIn();
  // The server's login redirected the new tab to the app, signed in by cookie.
  await tab.waitForURL(mock.url + "/");
  // This tab notices by itself.
  await inApp();
  await visible("What would you like to know, Ann?");
  assert.equal(mock.state.auth.popups, 1);
  const me = requests("GET", "/v1/me").at(-1);
  assert.equal(me.auth, "", "a bearer token was sent");
  assert.equal(me.cookie, true);
  assert.equal(me.header, "ko");
  // A state-changing call carries the CSRF header, and still no token.
  mock.releaseAsk();
  await ask(Q.default);
  await visible("Northwind has 42 active customers");
  const post = askPaths().at(-1);
  assert.equal(post.header, "ko");
  assert.equal(post.auth, "");
  // Nothing about the session is in web storage or readable by the page.
  const stored = await page.evaluate(() => JSON.stringify([{ ...localStorage }, { ...sessionStorage }, document.cookie]));
  assert.ok(!stored.includes("mock-session") && !stored.includes("ann-token"), stored);
});

test("ui_oidc_reload_and_new_tabs_restore_the_session_from_the_cookie", async () => {
  await signedOut({ oidc: true, devTokens: false });
  const tab = await providerSignIn();
  await inApp();
  await tab.close();
  await page.reload();
  await inApp();
  await visible("What would you like to know, Ann?");
  // A deep link in a fresh tab of the same browser needs no new sign-in either.
  const other = await ctx.newPage();
  other.setDefaultTimeout(LONG);
  await other.goto(mock.url + "/memory");
  await inApp(other);
  await other.getByText("Remember things about me").first().waitFor({ state: "visible" });
  // Another browser has no cookie: it sees the card, not the app.
  const stranger = await browser.newContext({ viewport: { width: 1000, height: 700 } });
  const sp = await stranger.newPage();
  sp.setDefaultTimeout(LONG);
  await sp.goto(mock.url + "/");
  await providerButton(sp).waitFor({ state: "visible" });
  await stranger.close();
});

test("ui_sign_out_ends_the_session_on_the_server", async () => {
  await signedOut({ oidc: true, devTokens: false });
  await providerSignIn();
  await inApp();
  await page.getByRole("button", { name: /^Account menu for/ }).click();
  await page.getByRole("menuitem", { name: "Sign out" }).click();
  await providerButton().waitFor({ state: "visible" });
  await until(() => requests("POST", "/auth/logout").length === 1, "the logout call");
  assert.equal(requests("POST", "/auth/logout")[0].header, "ko");
  assert.equal(mock.state.auth.session, false);
  // Signed out for good: a reload does not bring the session back.
  await page.reload();
  await providerButton().waitFor({ state: "visible" });
  assert.equal(await page.getByText("What would you like to know").count(), 0);
});

// A name made from the start of the address ("jacobbeck.dev", the owner's screenshot of 2026-12-13) is not a name:
// the greeting leaves it out, and the person is asked once what to call them.
test("ui_a_name_made_from_the_address_is_left_out_of_the_greeting_and_the_person_is_asked_once", async () => {
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 } });
  const pg = await ctx.newPage();
  pg.setDefaultTimeout(LONG);
  try {
    await signIn("jo-token", "/", pg);
    await pg.getByText("What would you like to know?", { exact: true }).waitFor({ state: "visible" });
    const prompt = pg.getByRole("group", { name: "Your name" });
    await prompt.getByText("What should we call you?").waitFor({ state: "visible" });
    // "Not now": gone, and still gone after a reload on this device.
    await button("Not now", pg).click();
    await prompt.waitFor({ state: "hidden" });
    await pg.reload();
    await field(pg, "Dev token").fill("jo-token");
    await pg.getByRole("button", { name: "Sign in" }).click();
    await pg.getByText("What would you like to know?", { exact: true }).waitFor({ state: "visible" });
    await pg.waitForTimeout(800);
    assert.equal(await prompt.count(), 0, "asked again after Not now");
  } finally {
    await ctx.close();
  }
  // Another device: asked again; an empty name cannot be saved; a typed one names the person everywhere.
  const ctx2 = await browser.newContext({ viewport: { width: 390, height: 844 } });
  const pg2 = await ctx2.newPage();
  pg2.setDefaultTimeout(LONG);
  try {
    await signIn("jo-token", "/", pg2);
    const prompt = pg2.getByRole("group", { name: "Your name" });
    await prompt.waitFor({ state: "visible" });
    assert.equal(await button("Save name", pg2).isDisabled(), true, "an empty name can be saved");
    await field(pg2, "Your name").fill("  Jo Park ");
    await button("Save name", pg2).click();
    await pg2.getByText("What would you like to know, Jo?").waitFor({ state: "visible" });
    await prompt.waitFor({ state: "hidden" });
    const sent = requests("PATCH", "/v1/me");
    assert.equal(sent.at(-1).body.display_name, "Jo Park");
    await pg2.reload();
    await field(pg2, "Dev token").fill("jo-token");
    await pg2.getByRole("button", { name: "Sign in" }).click();
    await pg2.getByText("What would you like to know, Jo?").waitFor({ state: "visible" });
    assert.equal(await prompt.count(), 0);
  } finally {
    await ctx2.close();
    delete mock.state.ownNames["person-jo"];
  }
  // A person with a real name is never asked.
  const ctx3 = await browser.newContext({ viewport: { width: 1280, height: 800 } });
  const pg3 = await ctx3.newPage();
  pg3.setDefaultTimeout(LONG);
  try {
    await signIn("ann-token", "/", pg3);
    await pg3.getByText("What would you like to know, Ann?").waitFor({ state: "visible" });
    await pg3.waitForTimeout(800);
    assert.equal(await pg3.getByRole("group", { name: "Your name" }).count(), 0);
  } finally {
    await ctx3.close();
  }
});

test("ui_session_that_ends_returns_to_sign_in_and_says_so", async () => {
  await signedOut({ oidc: true, devTokens: false });
  await providerSignIn();
  await inApp();
  await visible("What would you like to know, Ann?");
  // The server forgets the session (idle timeout, revoked by an administrator).
  mock.state.auth.session = false;
  await nav("Memory");
  await providerButton().waitFor({ state: "visible" });
  await visible("Your session ended. Sign in again.");
});

test("ui_refused_sign_in_shows_the_reason_plainly", async () => {
  await signedOut({ oidc: true, devTokens: false, refuse: "not_provisioned" });
  const tab = await providerSignIn();
  // The tab the provider sent back shows why; this one keeps waiting and can be left.
  await tab.getByText("Your administrator has not added you to this workspace yet.", { exact: false }).first().waitFor({ state: "visible" });
  assert.equal(new URL(tab.url()).search, "", "the reason stays in the address");
  assert.equal(await tab.getByText("What would you like to know").count(), 0);
  await providerButton(tab).waitFor({ state: "visible" }); // and can try again
  await visible("Finish signing in in the window that opened.");
  await button("Cancel").click();
  await providerButton().waitFor({ state: "visible" });
  // A reload of the refused tab starts clean.
  await tab.reload();
  await providerButton(tab).waitFor({ state: "visible" });
  assert.equal(await tab.getByText("Your administrator has not added you").count(), 0);
});

test("ui_every_refusal_has_its_own_words_and_nothing_else_is_shown", async () => {
  const words = {
    no_workspace: "No workspace uses this email domain.",
    not_provisioned: "has not added you to this workspace yet",
    deactivated: "has been deactivated",
    email_unverified: "has not verified your email address",
    domain_not_allowed: "email domain is not allowed",
    state_mismatch: "started in another window or has been used already",
    login_expired: "took too long or was started in another browser",
    provider_denied: "cancelled or refused the sign-in",
    token_invalid: "could not be verified",
    provider_error: "did not answer correctly",
    server_error: "went wrong on our side",
  };
  Object.assign(mock.state.auth, { oidc: true, devTokens: false });
  for (const [code, fragment] of Object.entries(words)) {
    await page.goto(`${mock.url}/?signin_error=${code}`);
    await visible(fragment);
  }
  await page.goto(`${mock.url}/?signin_error=something_new`);
  await visible("Sign-in was refused (something_new).");
  // What does not look like a code is not echoed.
  await page.goto(`${mock.url}/?signin_error=%3Cb%3Ehi%3C/b%3E&x=1`);
  await providerButton().waitFor({ state: "visible" });
  assert.equal(await page.getByText("Sign-in was refused").count(), 0);
  assert.ok(!(await body()).includes("<b>"));
});

test("ui_blocked_sign_in_window_says_how_to_fix_it", async () => {
  await ctx.addInitScript(() => { window.open = () => null; });
  await signedOut({ oidc: true, devTokens: false });
  await providerButton().click();
  await visible("Your browser blocked the sign-in window.");
  assert.equal(mock.state.auth.popups, 0);
  await providerButton().waitFor({ state: "visible" });
});

test("ui_dev_token_still_works_beside_the_provider", async () => {
  await signedOut({ oidc: true, devTokens: true });
  await devField().fill("lea-token");
  await page.getByRole("button", { name: "Sign in" }).click();
  await visible("What would you like to know, Lea?");
  assert.equal(requests("GET", "/v1/me").at(-1).auth, "lea-token");
  assert.equal(requests("GET", "/v1/me").at(-1).header, "ko");
});

// ---- Spec 0048: erasure, interviews to resume, voice, roles, audit, the search index ----------

const openEvidence = async (n = 1) => {
  mock.releaseAsk();
  await ask(Q.default);
  await visible("Northwind has 42 active customers");
  await button(`Citation ${n}`).click();
  const panel = page.getByRole("region", { name: "Evidence" });
  await panel.waitFor({ state: "visible" });
  return panel;
};
const deletes = () => mock.log.filter((r) => r.method === "DELETE" && r.path.startsWith("/v1/sources/"));

test("ui_erase_source_says_what_cannot_be_undone_and_asks_twice", async () => {
  await signIn("ann-token");
  const panel = await openEvidence(1);
  const t = await panel.innerText();
  assert.ok(t.includes("3 underlying sources"), t);
  await button("Erase source s1").click();
  await visible("This cannot be undone");
  const warning = await panel.innerText();
  assert.ok(/destroyed/.test(warning) && /withdrawn from answers/.test(warning), warning);
  assert.equal(deletes().length, 0, "erased before the confirmation");
  // Keeping it closes the question and sends nothing.
  await button("Keep the source").click();
  await until(async () => !(await body()).includes("This cannot be undone"), "the question to close");
  assert.equal(deletes().length, 0);
  // Confirming erases it.
  await button("Erase source s1").click();
  await button("Confirm erase of source s1").click();
  await visible("Erased. 1 statement was withdrawn");
  await visible("Waiting to be removed from stored history; due by 2 January 2027.");
  await visible("Stored history is purged within 30 days, and backups older than that must be allowed to expire.");
  assert.deepEqual(deletes().map((r) => r.path), ["/v1/sources/s1"]);
  assert.equal(await button("Erase source s1").count(), 0, "an erased source can be erased again");
});

test("ui_erase_source_that_is_not_yours_is_refused_in_plain_words", async () => {
  await signIn("ann-token");
  await openEvidence(1);
  await button("Erase source s2").click();
  await button("Confirm erase of source s2").click();
  await visible("You can erase a source you wrote. An admin can erase any source.");
  assert.deepEqual(mock.state.erased, []);
});

test("ui_interviews_list_resumes_an_active_interview_and_starts_a_scheduled_one", async () => {
  await signIn("ann-token");
  await nav("Interviews");
  await visible("Your interviews");
  await visible("Supplier onboarding");
  await visible("2 replies so far");
  await visible("Returns policy");
  await visible("Not started yet");
  assert.ok(!(await body()).includes("Old pricing"), "a finished interview can be resumed");
  assert.equal(requests("GET", "/v1/interviews").length >= 1, true);
  await button("Resume Supplier onboarding").click();
  await visible("Who signs off a supplier before the first order?");
  await visible("Your 2 earlier replies are saved");
  // It carries on: the reply goes to the same interview.
  await field(page, "Your reply").fill("The purchasing lead signs off.");
  await page.keyboard.press("Enter");
  await visible("And what happens after that?");
  assert.equal(requests("POST", "/v1/interviews/iv-act/reply").length, 1);
  assert.equal(requests("POST", "/v1/interviews").length, 0, "resuming created a new interview");
  await button("Finish").click();
  await visible("Interview finished");
  await button("New interview").click();
  await visible("Returns policy");
  // The list is read again after "New interview": wait for that, then check it.
  await until(async () => !(await body()).includes("Supplier onboarding"), "the finished interview to leave the list");
  // A scheduled one is started.
  await button("Start Returns policy").click();
  await visible("who decides when a return is refused?");
  assert.equal(requests("POST", "/v1/interviews/iv-sched/start").length, 1);
});

const recording = (name, mimeType, size = 12) => ({ name, mimeType, buffer: Buffer.alloc(size, 1) });
async function pickRecording(file) {
  const [chooser] = await Promise.all([page.waitForEvent("filechooser"), button("Answer with a recording").click()]);
  await chooser.setFiles(file);
}
async function resumeActive() {
  await signIn("ann-token");
  await nav("Interviews");
  await button("Resume Supplier onboarding").click();
  await visible("Who signs off a supplier before the first order?");
}

test("ui_voice_upload_sends_the_recording_shows_what_was_heard_and_plays_the_reply", async () => {
  await page.addInitScript(() => {
    window.__plays = 0;
    const start = AudioBufferSourceNode.prototype.start;
    AudioBufferSourceNode.prototype.start = function (...a) {
      window.__plays += 1;
      return start.apply(this, a);
    };
  });
  await resumeActive();
  await pickRecording(recording("answer.mp3", "audio/mpeg", 12));
  await visible("They usually pay in 45 days.");
  await visible("Heard from your recording");
  await visible("Thanks. Who approves the exceptions?");
  const up = mock.state.voice.uploads;
  assert.equal(up.length, 1);
  assert.deepEqual({ id: up[0].id, type: up[0].type, bytes: up[0].bytes }, { id: "iv-act", type: "audio/mpeg", bytes: 12 });
  // The returned audio plays on request.
  await button("Play the interviewer's message").click();
  await until(() => page.evaluate(() => window.__plays >= 1), "the reply to play");
});

test("ui_voice_upload_without_audio_back_has_no_play_button_and_confidential_is_sent", async () => {
  mock.state.voice.withAudio = false;
  await resumeActive();
  await button("Confidential").click();
  await pickRecording(recording("answer.wav", "audio/wav"));
  await visible("Thanks. Who approves the exceptions?");
  assert.equal(await button("Play the interviewer's message").count(), 0);
  assert.equal(mock.state.voice.uploads[0].query, "?confidential=true&wait=20");
});

test("ui_voice_reply_is_queued_and_followed_like_a_text_reply", async () => {
  // The server stores what was heard and answers 202 with the work; the interviewer's answer
  // comes when the work is done (spec 0065), with no spoken audio for it.
  mock.state.ivwork.hold = true;
  await resumeActive();
  await pickRecording(recording("answer.mp3", "audio/mpeg", 12));
  await visible("They usually pay in 45 days.");
  await visible("Heard from your recording");
  await visible("The interviewer is reading your reply");
  assert.ok(!(await body()).includes("Thanks. Who approves the exceptions?"), "the answer is shown before it exists");
  assert.equal(await button("Play the interviewer's message").count(), 0);
  mock.finishInterviewWork();
  await visible("Thanks. Who approves the exceptions?");
  assert.equal(await button("Play the interviewer's message").count(), 0, "no audio for a message that came after the request");
});

test("ui_voice_upload_says_why_it_cannot_be_sent", async () => {
  await resumeActive();
  // Not a recording: nothing is sent.
  await pickRecording(recording("notes.txt", "text/plain"));
  await visible("That file is not a recording the server accepts");
  assert.equal(mock.state.voice.uploads.length, 0);
  // The server has no speech-to-text: its words are shown, and the conversation stays.
  mock.state.voice.available = false;
  await pickRecording(recording("answer.mp3", "audio/mpeg"));
  await visible("this server has no speech-to-text provider configured");
  assert.equal(await field(page, "Your reply").count(), 1);
});

const clearancesBox = (role) => field(page, `Clearances for ${role}`);

test("ui_settings_roles_clearances_edit_and_save", async () => {
  await signIn("lea-token", "/settings/models");
  await visible("Who can read what");
  for (const r of ["admin", "lead", "member"]) await clearancesBox(r).waitFor({ state: "visible" });
  assert.equal(await clearancesBox("lead").inputValue(), "confidential");
  assert.equal(await button("Save clearances for member").isDisabled(), true, "save is offered with nothing changed");
  await clearancesBox("member").fill("confidential,  hr");
  await button("Save clearances for member").click();
  await visible("member is now cleared for confidential, hr");
  assert.deepEqual(mock.state.clearanceBodies, [{ clearances: ["confidential", "hr"] }]);
  assert.deepEqual(mock.state.roles.find((r) => r.name === "member").clearances, ["confidential", "hr"]);
  // Taking them away says so.
  await clearancesBox("member").fill("");
  await button("Save clearances for member").click();
  await visible("member is now cleared for no sensitive labels");
  assert.deepEqual(mock.state.roles.find((r) => r.name === "member").clearances, []);
  // The server's refusal is shown beside the role.
  await clearancesBox("lead").fill("internal");
  await button("Save clearances for lead").click();
  await visible("the system label cannot be granted to a role");
});

test("ui_settings_audit_export_reads_every_page_and_copies_it", async () => {
  await ctx.grantPermissions(["clipboard-read", "clipboard-write"]);
  mock.state.auditPageSize = 2;
  await signIn("lea-token", "/settings/models");
  await visible("Audit export");
  assert.equal(await button("Download as file").count(), 0, "a file download is offered to a dev-token session");
  await button("Export audit log").click();
  await visible("5 entries exported.");
  const audits = mock.log.filter((r) => r.method === "GET" && r.path.startsWith("/v1/audit"));
  assert.equal(audits.length, 3, audits.map((a) => a.path).join("\n"));
  assert.ok(!audits[0].path.includes("cursor") && audits[1].path.includes("cursor="), audits.map((a) => a.path).join("\n"));
  await button("Copy export").click();
  await visible("Copied 5 entries.");
  const copied = await page.evaluate(() => navigator.clipboard.readText());
  const lines = copied.trim().split("\n").map((l) => JSON.parse(l));
  assert.equal(lines.length, 5);
  assert.equal(lines[0].message, "audit: audit_export");
});

test("ui_settings_audit_export_takes_dates_and_refuses_a_bad_one", async () => {
  await signIn("lea-token", "/settings/models");
  await field(page, "From (date, optional)").fill("tomorrow");
  await button("Export audit log").click();
  await visible("From must be a date like 2026-12-01.");
  assert.equal(mock.log.filter((r) => r.path.startsWith("/v1/audit")).length, 0, "a bad date was sent");
  await field(page, "From (date, optional)").fill("2026-12-02");
  await field(page, "Until (date, optional)").fill("2026-12-04");
  await button("Export audit log").click();
  await visible("2 entries exported.");
  const q = new URL(mock.url + mock.log.filter((r) => r.path.startsWith("/v1/audit")).at(-1).path).searchParams;
  assert.equal(q.get("since"), "2026-12-02T00:00:00Z");
  assert.equal(q.get("until"), "2026-12-04T00:00:00Z");
});

test("ui_settings_audit_download_is_offered_to_a_cookie_session", async () => {
  await signedOut({ oidc: true, devTokens: false, person: "lea-token" });
  const tab = await providerSignIn();
  await tab.waitForURL(mock.url + "/");
  await inApp();
  await page.goto(mock.url + "/settings/models");
  await visible("Audit export");
  const popup = ctx.waitForEvent("page");
  await button("Download as file").click();
  await popup;
  // The browser asked the server for the file itself, with the session cookie and no token.
  await until(() => mock.log.some((r) => r.path.startsWith("/v1/audit")), "the browser to ask for the file");
  const asked = mock.log.find((r) => r.path.startsWith("/v1/audit"));
  assert.equal(asked.path, "/v1/audit?limit=1000");
  assert.equal(asked.cookie, true);
  assert.equal(asked.auth, "");
});

test("ui_settings_rebuild_search_index_queues_a_job", async () => {
  await signIn("lea-token", "/settings/models");
  await visible("Rebuild search index");
  assert.equal(requests("POST", "/v1/admin/reindex").length, 0);
  await button("Rebuild search index").click();
  await visible("Rebuild queued (job 1).");
  assert.equal(requests("POST", "/v1/admin/reindex").length, 1);
});

test("ui_settings_erasures_table_says_in_plain_words_what_became_of_each_erasure", async () => {
  await signIn("lea-token", "/settings/models");
  await visible("Erasures");
  const table = page.getByRole("table", { name: "Erasures" });
  await table.waitFor({ state: "visible" });
  const t = (await table.innerText()).replace(/\s+/g, " ");
  assert.ok(t.includes("Removed from stored history on 2 November 2026."), t);
  assert.ok(t.includes("Overdue: this should have been removed from stored history by 31 October 2026."), t);
  assert.ok(t.includes("This storage cannot remove it from history yet"), t);
  assert.equal(await table.getByRole("row").count(), 4, "a header and three erasures");
  assert.ok((await body()).includes("Stored history is purged within 30 days"));
  assert.equal(requests("GET", "/v1/admin/erasures").length, 1);
  // The plain sentences for a waiting purge also reach the list after an erasure.
  mock.state.erasures.unshift({ commit: "e9", kind: "person", sources: ["s9"], subject: "99998888-aaaa-bbbb-cccc-ddddeeee0002", purge: { state: "pending", erased_at: "2026-12-01T09:00:00Z", purged_at: null, due_at: "2026-12-31T09:00:00Z" } });
  await page.reload();
  await field(page, "Dev token").fill("lea-token");
  await page.getByRole("button", { name: "Sign in" }).click();
  await visible("Waiting to be removed from stored history; due by 31 December 2026.");
});

test("ui_settings_admin_sections_are_not_shown_to_a_member", async () => {
  const ann = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  const ap = await ann.newPage();
  ap.setDefaultTimeout(LONG);
  await signIn("ann-token", "/settings/models", ap);
  await ap.getByText("This page isn't available").first().waitFor({ state: "visible" });
  const t = await body(ap);
  assert.ok(!/Who can read what|Audit export|Rebuild search index|Erasures/.test(t), t);
  for (const p of ["/v1/roles", "/v1/audit", "/v1/admin/reindex", "/v1/admin/erasures"]) {
    assert.equal(mock.log.filter((r) => r.path.startsWith(p)).length, 0, `a member asked for ${p}`);
  }
  await ann.close();
});

// The screenshots of the spec, at deviceScaleFactor 2 (the phone at its own).
// --- The upload vault (spec 0052) ---------------------------------------------------------------
const doc = (name, content = "Returns are accepted within 30 days.", mimeType = "text/plain") => ({ name, mimeType, buffer: Buffer.from(content) });
/** Presses a button that opens the file picker and gives it files. */
async function pickInto(name, files, pg = page) {
  const [chooser] = await Promise.all([pg.waitForEvent("filechooser"), button(name, pg).first().click()]);
  await chooser.setFiles(files);
}
async function openVault(token = "ann-token") {
  await signIn(token);
  await nav("Vault");
  await visible("Files you and your colleagues added");
}
/** A filter pill of the Files screen, by its label ("Type", or "Type: PDF" once it has a value). */
const pill = (name, pg = page) => pg.getByRole("button", { name, exact: true });
const menuItem = (name, pg = page) => pg.locator(`[role^="menuitem"][aria-label="${name}"]`);
const filesLog = (method, p) => mock.log.filter((r) => r.method === method && r.path === p);

test("ui_vault_lists_what_the_person_can_read_with_each_reading_state_and_filters", async () => {
  await openVault();
  await visible("Returns policy.docx");
  await visible("Draft pricing.csv");
  await visible("Sales playbook.md");
  assert.ok(!(await body()).includes("Salary bands"), "a confidential file is listed to someone not cleared");
  await visible("No text found");
  await visible("Could not be read");
  await visible("Ready");
  // Filters go to the server (spec 0183: the pills have their own tests below).
  await pill("Where").click();
  await menuItem("My files").click();
  await until(() => filesLog("GET", "/v1/files?owner=mine&limit=50").length === 1, "the mine filter");
  await until(async () => !(await body()).includes("Returns policy.docx"), "the list to narrow");
  await visible("Draft pricing.csv");
  await pill("Where: My files").click();
  await menuItem("Shared with me").click();
  await visible("Returns policy.docx");
  await until(async () => !(await body()).includes("Draft pricing.csv"), "the list to narrow");
  await pill("Where: Shared with me").click();
  await menuItem("Anywhere").click();
  await pill("Type").click();
  await menuItem("PDF").click();
  await visible("Scan 0042.pdf");
  await until(async () => !(await body()).includes("Returns policy.docx"), "the list to narrow to PDFs");
  // A search with no match says so and offers a way back.
  await page.keyboard.press("Escape");
  await button("Remove filter: PDF").click();
  await field(page, "Search files").fill("zzz");
  await page.keyboard.press("Enter");
  await visible("No files match");
  await button("Clear filters", page).first().click();
  await visible("Returns policy.docx");
});

// --- Files filters (spec 0183) --------------------------------------------------------------------
const listPaths = () => mock.log.filter((r) => r.method === "GET" && r.path.startsWith("/v1/files?")).map((r) => r.path);
// The file rows, in order: each is a button labelled "Open <name>" (the sidebar's "Open questions" is not one).
const rowsShown = (pg = page) => pg.evaluate(() => [...document.querySelectorAll('[aria-label^="Open "]')].map((e) => e.getAttribute("aria-label")).filter((l) => l !== "Open questions" && l !== "Open menu" && l !== "Open more"));
const gone = (t) => until(async () => !(await body()).includes(t), `${t} to leave the list`);
const countIs = (t) => until(async () => (await body()).includes(t), `the count line "${t}"`);

test("ui_vault_search_runs_after_a_pause_with_no_button_and_a_stale_answer_is_dropped", async () => {
  await page.clock.install({ time: new Date("2026-12-05T10:00:00Z") });
  await openVault();
  await visible("Draft pricing.csv");
  assert.equal(await button("Search").count(), 0, "a Search button is still there");
  await page.clock.pauseAt(new Date("2026-12-05T10:01:00Z"));
  const before = listPaths().length;
  // Typing does not ask on every key; a pause does.
  await field(page, "Search files").pressSequentially("pric");
  await page.clock.runFor(200);
  assert.equal(listPaths().length, before, "asked before the pause");
  await page.clock.runFor(150);
  await until(() => listPaths().length === before + 1, "the search");
  assert.match(listPaths().at(-1), /[?&]q=pric&/);
  await page.clock.resume();
  await visible("Draft pricing.csv");
  await gone("Returns policy.docx");
  await countIs("1 file");
  // A late answer to an old search is never shown: hold "pric", search "returns", release the old one.
  mock.holdFiles("play");
  await field(page, "Search files").fill("play");
  await page.keyboard.press("Enter");
  await until(() => listPaths().some((p) => /q=play/.test(p)), "the held search");
  await field(page, "Search files").fill("returns");
  await page.keyboard.press("Enter");
  await visible("Returns policy.docx");
  mock.releaseFiles();
  await page.waitForTimeout(400);
  assert.ok((await body()).includes("Returns policy.docx"), "the late answer replaced the newer list");
  assert.ok(!(await body()).includes("Sales playbook.md"), "the stale answer was shown");
  // The (x) clears the box and the search.
  await button("Clear search").click();
  await visible("Draft pricing.csv");
  assert.equal(await field(page, "Search files").inputValue(), "");
});

test("ui_vault_each_pill_opens_a_menu_by_mouse_and_by_keyboard_and_says_its_choice", async () => {
  await openVault();
  await visible("Draft pricing.csv");
  for (const name of ["Where", "Type", "Added", "Status", "Sort: Newest"]) await pill(name).waitFor({ state: "visible" });
  // Mouse: Status.
  await pill("Status").click();
  for (const c of ["Any", "Ready", "Still being read", "Could not be read"]) await menuItem(c).waitFor({ state: "visible" });
  await menuItem("Could not be read").click();
  await pill("Status: Failed").waitFor({ state: "visible" });
  await visible("Broken export.xlsx");
  await gone("Draft pricing.csv");
  await countIs("1 file");
  assert.match(listPaths().at(-1), /status=failed/);
  // Keyboard: Enter opens Sort with the first row focused, Escape closes it.
  await pill("Sort: Newest").focus();
  await page.keyboard.press("Enter");
  await menuItem("Newest first").waitFor({ state: "visible" });
  assert.equal(await menuItem("Newest first").getAttribute("aria-checked"), "true", "the current choice is not announced as checked");
  await page.keyboard.press("Escape");
  await menuItem("Newest first").waitFor({ state: "hidden" });
  // (nsh 0.8.0: a menu opened a second time by key does not put the focus on its first row, the account
  // menu included, so each keyboard path below opens a different pill.)
  await pill("Added").focus();
  await page.keyboard.press("Space");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await pill("Added: Last 7 days").waitFor({ state: "visible" });
  assert.match(listPaths().at(-1), /since=\d{4}-\d\d-\d\dT/);
  await pill("Sort: Newest").click();
  await menuItem("Oldest first").click();
  await pill("Sort: Oldest").waitFor({ state: "visible" });
  assert.match(listPaths().at(-1), /sort=oldest/);
  // Added computes since from this browser's clock.
  await pill("Added: Last 7 days").click();
  await menuItem("Today").click();
  await pill("Added: Today").waitFor({ state: "visible" });
  const since = new URL(mock.url + listPaths().at(-1)).searchParams.get("since");
  const age = Date.now() - Date.parse(since);
  assert.ok(age >= 0 && age <= 24 * 3600 * 1000, `today starts ${age} ms ago`);
});

test("ui_vault_type_takes_several_choices_and_chips_and_clear_all_take_them_off", async () => {
  await openVault();
  await visible("Draft pricing.csv");
  await countIs("5 files");
  await pill("Type").click();
  await menuItem("PDF").click();
  await menuItem("Spreadsheets").click();
  // The menu stays open while several are picked.
  await menuItem("Documents").waitFor({ state: "visible" });
  await page.keyboard.press("Escape");
  await pill("Type: PDF +1").waitFor({ state: "visible" });
  assert.match(listPaths().at(-1), /type=pdf%2Cspreadsheets/);
  await visible("Scan 0042.pdf");
  await visible("Broken export.xlsx");
  await gone("Returns policy.docx");
  await countIs("3 files");
  await button("Remove filter: PDF").waitFor({ state: "visible" });
  await button("Remove filter: Spreadsheets").waitFor({ state: "visible" });
  await button("Clear all").waitFor({ state: "visible" });
  // One chip off.
  await button("Remove filter: PDF").click();
  await gone("Scan 0042.pdf");
  await pill("Type: Spreadsheets").waitFor({ state: "visible" });
  assert.equal(await button("Clear all").count(), 0, "Clear all with one filter");
  // Two filters, then Clear all.
  await pill("Where").click();
  await menuItem("My files").click();
  await pill("Status").click();
  await menuItem("Ready").click();
  await button("Clear all").click();
  await visible("Returns policy.docx");
  await countIs("5 files");
  assert.equal(await button("Remove filter: Ready").count(), 0);
  await pill("Type").waitFor({ state: "visible" });
});

test("ui_vault_filters_live_in_the_address_and_survive_reload_and_back", async () => {
  await openVault();
  await visible("Draft pricing.csv");
  await pill("Type").click();
  await menuItem("Documents").click();
  await page.keyboard.press("Escape");
  await pill("Sort: Newest").click();
  await menuItem("Name A to Z").click();
  await field(page, "Search files").fill("s");
  await page.keyboard.press("Enter");
  await until(() => /\/vault\?q=s&type=documents&sort=name$/.test(page.url()), "the address to hold the filters");
  const shown = await rowsShown();
  assert.ok(shown.length >= 2, "no rows to compare");
  assert.deepEqual(shown, [...shown].sort((a, b) => a.toLowerCase().localeCompare(b.toLowerCase())), "not in name order");
  // Reload: the same list.
  await page.reload();
  await field(page, "Dev token").fill("ann-token");
  await page.getByRole("button", { name: "Sign in" }).click();
  await pill("Type: Documents").waitFor({ state: "visible" });
  await pill("Sort: Name").waitFor({ state: "visible" });
  assert.equal(await field(page, "Search files").inputValue(), "s");
  await until(async () => (await rowsShown()).join("|") === shown.join("|"), "the same list after a reload");
  // Back goes to the filters before the last change.
  await pill("Status").click();
  await menuItem("Ready").click();
  await pill("Status: Ready").waitFor({ state: "visible" });
  await page.goBack();
  await pill("Status").waitFor({ state: "visible" });
  assert.match(page.url(), /\/vault\?q=s&type=documents&sort=name$/);
  // A link with junk in it opens the list, with only what is valid.
  await page.goto(mock.url + "/vault?type=pdf,bogus&added=never&sort=sideways&where=mine&q=%E0%A4%A");
  await field(page, "Dev token").fill("ann-token");
  await page.getByRole("button", { name: "Sign in" }).click();
  await pill("Type: PDF").waitFor({ state: "visible" });
  await pill("Where: My files").waitFor({ state: "visible" });
  await pill("Added").waitFor({ state: "visible" });
  await pill("Sort: Newest").waitFor({ state: "visible" });
  assert.ok(!(await body()).includes("HTTP 400"), "a bad link showed an error");
});

test("ui_vault_the_filter_bar_is_one_row_and_nothing_overflows_on_a_phone", async () => {
  const phone = await browser.newContext({ ...devices["iPhone 13"] });
  const pp = await phone.newPage();
  pp.setDefaultTimeout(LONG);
  await signIn("ann-token", "/vault?type=pdf,documents,spreadsheets&where=mine&added=30d&status=ready", pp);
  await pill("Type: PDF +2", pp).waitFor({ state: "visible" });
  await pp.waitForTimeout(500);
  const tops = await Promise.all(["Where: My files", "Type: PDF +2", "Added: Last 30 days", "Status: Ready", "Sort: Newest"].map(async (n) => (await pill(n, pp).boundingBox())?.y));
  assert.ok(tops.every((y) => y !== undefined && Math.abs(y - tops[0]) < 2), `the pills are not on one row: ${tops}`);
  const m = await pp.evaluate(() => ({ sw: document.documentElement.scrollWidth, iw: window.innerWidth, bw: document.body.scrollWidth }));
  assert.equal(m.sw, m.iw, `the page scrolls sideways: ${JSON.stringify(m)}`);
  assert.ok(m.bw <= m.iw, JSON.stringify(m));
  await phone.close();
});

// --- Files on a phone (spec 0186) -------------------------------------------------------------------
async function phoneVault(path = "/vault") {
  const phone = await browser.newContext({ ...devices["iPhone 13"] });
  const pp = await phone.newPage();
  pp.setDefaultTimeout(LONG);
  await signIn("ann-token", path, pp);
  await pp.getByText("Draft pricing.csv").first().waitFor({ state: "visible" });
  await pp.waitForTimeout(500);
  return { phone, pp };
}
const inView = async (name, pg) => {
  const b = await pg.getByRole("button", { name, exact: true }).boundingBox();
  const vh = pg.viewportSize().height, vw = pg.viewportSize().width;
  return b !== null && b.y >= 0 && b.y + b.height <= vh && b.x >= 0 && b.x + b.width <= vw + 1;
};

test("ui_vault_phone_first_screen_has_search_sort_and_filters_with_a_compact_upload_row", async () => {
  const { phone, pp } = await phoneVault();
  const vh = pp.viewportSize().height;
  const search = await field(pp, "Search files").boundingBox();
  assert.ok(search && search.y + search.height < vh * 0.6, `the search box is low on the first screen: ${JSON.stringify(search)}`);
  assert.ok(await inView("Where", pp), "Where is not on the first screen");
  assert.ok(await inView("Type", pp), "Type is not on the first screen");
  assert.ok(await inView("Sort: Newest", pp), "Sort is not reachable without swiping");
  // The upload card is one row: no drop-area text, no placement choices, no labels field until Options is opened.
  assert.ok(await button("More filters", pp).count() === 1);
  const t = await body(pp);
  assert.ok(!t.includes("Pick files from this device"), "the full upload card is shown on a phone");
  assert.equal(await button("Add for: Everyone in the company", pp).count(), 0);
  const up = await button("Upload files", pp).boundingBox();
  assert.ok(up && up.y + up.height < search.y, "the upload row is not above the search box");
  // The bar scrolls, and says so: an arrow at its end takes the rest into view.
  const more = button("More filters", pp);
  await more.waitFor({ state: "visible" });
  await more.click();
  await pp.waitForTimeout(600);
  assert.ok(await inView("Status", pp), "Status did not come into view");
  await until(async () => (await button("More filters", pp).count()) === 0, "the arrow to go once the end is reached");
  const m = await pp.evaluate(() => ({ sw: document.documentElement.scrollWidth, iw: window.innerWidth }));
  assert.equal(m.sw, m.iw, "the page scrolls sideways");
  // Sort works from where it is.
  await pill("Sort: Newest", pp).click();
  await menuItem("Name A to Z", pp).click();
  await until(async () => listPaths().some((p) => p.includes("sort=name")), "the sort request");
  await phone.close();
});

test("ui_vault_desktop_has_the_full_upload_card_and_no_scroll_arrow", async () => {
  await openVault();
  await visible("Pick files from this device");
  await button("Add for: Everyone in the company").waitFor({ state: "visible" });
  assert.equal(await button("More filters").count(), 0);
  assert.ok(await inView("Sort: Newest", page));
});

test("ui_vault_phone_uploading_works_from_the_compact_row_and_its_options_open_on_demand", async () => {
  const { phone, pp } = await phoneVault();
  await pp.getByText("Only me").first().waitFor({ state: "visible" });
  await pickInto("Upload files", [doc("terms.txt")], pp);
  await pp.getByText("Added and read.").first().waitFor({ state: "visible" });
  assert.equal(mock.state.uploads.length, 1);
  assert.equal(mock.state.uploads[0].placement, "personal");
  await button("Upload options: who can read it, labels", pp).click();
  await button("Add for: Everyone in the company", pp).click();
  await field(pp, "Sensitivity labels (optional)").waitFor({ state: "visible" });
  await pickInto("Upload files", [doc("other.txt", "other bytes")], pp);
  await until(async () => mock.state.uploads.length === 2, "the second upload");
  assert.equal(mock.state.uploads[1].placement, "company");
  await button("Hide upload options", pp).click();
  await pp.getByText("Company", { exact: true }).first().waitFor({ state: "visible" });
  await phone.close();
});

test("ui_vault_a_file_with_no_readable_text_says_so_on_its_row", async () => {
  await openVault();
  await visible("No readable text (the PDF has no text layer), so answers cannot use this file.");
  // The explanation wraps in full; it is never cut with an ellipsis.
  const exp = await page.getByText("No readable text (the PDF").first().textContent();
  assert.ok(exp.endsWith("cannot use this file."), exp);
  // It is not "ready", "reading" or "failed": only Any shows it.
  await pill("Status").click();
  await menuItem("Ready").click();
  await until(async () => !(await body()).includes("Scan 0042.pdf"), "the scan to leave Ready");
  await pill("Status: Ready").click();
  await menuItem("Could not be read").click();
  await visible("Broken export.xlsx");
  assert.ok(!(await body()).includes("Scan 0042.pdf"));
  assert.ok(!(await body()).includes("No readable text"));
});

test("ui_filters_screenshots_for_files_on_a_phone_are_written", async () => {
  const { phone, pp } = await phoneVault();
  await pp.screenshot({ path: path.join(shotDir, "files-phone-first-screen.png") });
  await button("Upload options: who can read it, labels", pp).click();
  await pp.waitForTimeout(500);
  await pp.screenshot({ path: path.join(shotDir, "files-phone-upload-options.png") });
  await phone.close();
  await signIn("ann-token", "/vault");
  await page.getByText("Draft pricing.csv").first().waitFor({ state: "visible" });
  await page.waitForTimeout(500);
  await page.screenshot({ path: path.join(shotDir, "files-desktop.png") });
});

test("ui_settings_admin_renames_the_workspace_and_the_header_follows", async () => {
  await signIn("lea-token", "/settings/models");
  await visible("Workspace name");
  assert.ok((await body()).includes("Northwind"));
  assert.equal(await button("Save workspace name").isDisabled(), true, "save is on with nothing changed");
  await field(page, "Workspace name").fill("  Contoso Retail ");
  await button("Save workspace name").click();
  await visible("The workspace is now called Contoso Retail.");
  assert.deepEqual(mock.state.tenantBodies, [{ name: "Contoso Retail" }]);
  await until(async () => (await body()).includes("Contoso Retail") && !(await body()).includes("Northwind"), "the header to show the new name");
  // It sticks after a reload.
  await signIn("lea-token", "/settings/models");
  await visible("Contoso Retail");
  await visible("Workspace name");
  await field(page, "Workspace name").scrollIntoViewIfNeeded();
  await page.waitForTimeout(500);
  await page.screenshot({ path: path.join(shotDir, "settings-workspace-name.png") });
});

test("ui_settings_a_refused_workspace_name_shows_the_server_text_and_keeps_the_draft", async () => {
  await signIn("lea-token", "/settings/models");
  await field(page, "Workspace name").fill("x".repeat(101));
  await button("Save workspace name").click();
  await visible("the workspace name can be at most 100 characters");
  assert.ok((await body()).includes("Northwind"), "the header changed on a refused name");
  assert.equal(await field(page, "Workspace name").inputValue(), "x".repeat(101));
  await field(page, "Workspace name").fill("   ");
  await button("Save workspace name").click();
  await visible("the workspace name cannot be empty");
  assert.equal(mock.state.tenantName, "Northwind");
});

test("ui_settings_a_member_has_no_workspace_name_field_and_the_server_refuses_them", async () => {
  await signIn("ann-token", "/settings/models");
  await visible("This page isn't available");
  assert.equal(await field(page, "Workspace name").count(), 0);
  const res = await page.evaluate(async () => (await fetch("/v1/tenant", { method: "PATCH", headers: { authorization: "Bearer ann-token", "content-type": "application/json" }, body: JSON.stringify({ name: "Mine" }) })).status);
  assert.equal(res, 403);
  assert.equal(mock.state.tenantName, "Northwind");
});

test("ui_vault_filter_screenshots_are_written", async () => {
  const shot = (name, pg) => pg.screenshot({ path: path.join(shotDir, name) });
  const settle = (pg) => pg.waitForTimeout(600);
  const phone = await browser.newContext({ ...devices["iPhone 13"] });
  const pp = await phone.newPage();
  pp.setDefaultTimeout(LONG);
  for (const [pg, kind] of [[pp, "phone"], [page, "desktop"]]) {
    await signIn("ann-token", "/vault", pg);
    await pg.getByText("Draft pricing.csv").first().waitFor({ state: "visible" });
    // Phone: scroll the page so the filters are what is looked at.
    const look = async () => { await pg.getByRole("button", { name: /^Where/ }).first().evaluate((e) => e.scrollIntoView({ block: "center" })); await settle(pg); };
    await look();
    await shot(`vault-filters-${kind}-none.png`, pg);
    await pill("Type", pg).click();
    await menuItem("PDF", pg).click();
    await menuItem("Spreadsheets", pg).click();
    await settle(pg);
    await shot(`vault-filters-${kind}-menu.png`, pg);
    await pg.keyboard.press("Escape");
    await pill("Where", pg).click();
    await menuItem("My files", pg).click();
    await pill("Status", pg).click();
    await menuItem("Could not be read", pg).click();
    await pill("Sort: Newest", pg).click();
    await menuItem("Name A to Z", pg).click();
    await pg.getByText("1 file").first().waitFor({ state: "visible" });
    await look();
    await shot(`vault-filters-${kind}-on.png`, pg);
  }
  await phone.close();
});

test("ui_vault_upload_says_each_state_and_sends_who_sees_and_labels", async () => {
  await openVault("lea-token");
  await button("Add for: Everyone in the company").click();
  await field(page, "Sensitivity labels (optional)").fill("confidential");
  await pickInto("Upload files", [doc("terms.txt")]);
  await visible("Added and read.");
  const up = mock.state.uploads;
  assert.equal(up.length, 1);
  assert.deepEqual(
    { name: up[0].name, type: up[0].type, placement: up[0].placement, labels: up[0].labels, auth: up[0].auth, header: up[0].header },
    { name: "terms.txt", type: "text/plain", placement: "company", labels: "confidential", auth: "lea-token", header: "ko" },
  );
  await visible("terms.txt");
  await field(page, "Sensitivity labels (optional)").fill("");
  // The same bytes again: nothing new is stored, and it says so.
  await pickInto("Upload files", [doc("terms-copy.txt")]);
  await visible("Already added here");
  // Reading takes time for some files: "Reading…" now, "Ready" when it is done.
  await pickInto("Upload files", [doc("pending-contract.pdf", "contract bytes", "application/pdf")]);
  await visible("Reading…");
  const pending = mock.state.files.find((f) => f.name === "pending-contract.pdf");
  mock.finishReading(pending.id);
  await until(async () => !(await body()).includes("Reading…"), "the file to be read");
  // No text, unreadable, too large, over the storage limit: each in a sentence.
  await pickInto("Upload files", [doc("photo.png", "png bytes", "image/png")]);
  await visible("No text found: no text found in the image");
  await pickInto("Upload files", [doc("broken-file.pdf", "broken bytes", "application/pdf")]);
  await visible("Could not be read: the file is damaged");
  await pickInto("Upload files", [doc("oversize.bin", "big bytes", "application/octet-stream")]);
  await visible("the file is larger than the limit of 25 MB");
  await pickInto("Upload files", [doc("quota.txt", "quota bytes")]);
  await visible("reached its storage limit");
  // The uploaded file is in the list, newest first.
  await visible("terms.txt");
});

test("ui_vault_a_label_you_are_not_cleared_for_is_refused_with_a_reason", async () => {
  // A member holds no label: the file would be hidden from them, so the server refuses (spec 0065).
  await openVault();
  await button("Add for: Everyone in the company").click();
  await field(page, "Sensitivity labels (optional)").fill("confidential");
  await pickInto("Upload files", [doc("hr-notes.txt")]);
  await visible("you are not cleared for that label");
  await visible("ask someone who is cleared");
  assert.equal(mock.state.uploads.length, 0, "the refused upload was stored");
  assert.ok(!(await body()).includes("Added and read."));
  // The same for relabelling a file of one's own.
  await field(page, "Sensitivity labels (optional)").fill("");
  await pickInto("Upload files", [doc("mine.txt", "my own notes")]);
  await visible("Added and read.");
  await button("Open mine.txt").click();
  // Labels are under "..." in the file's header; the item opens the Access tab with the field.
  await button("More actions").click();
  await menuItem("Change labels").click();
  await field(page, "Labels, separated by commas").fill("confidential");
  await button("Save labels").click();
  await visible("You cannot relabel this file. You are not cleared for that label");
  assert.deepEqual(mock.state.files.find((f) => f.name === "mine.txt").labels, []);
  await visible("You can only add a label you are cleared for yourself");
});

test("ui_vault_item_page_shows_text_views_knowledge_and_adds_a_view", async () => {
  await openVault();
  await button("Open Returns policy.docx").click();
  await visible("Who can see it");
  await visible("Everyone in the company");
  // 60 lines of text: 40 are shown, the rest on request.
  await visible("Line 40:");
  assert.ok(!(await body()).includes("Line 41:"), "the text is not collapsed");
  await button("Show all 60 lines").click();
  await visible("Line 60:");
  await button("Show less").click();
  // Views are attributed, and the page says they are not facts.
  await visible("The 30 days start at delivery, not at invoice.");
  await visible("Lea");
  await visible("never treated as a fact");
  await visible("Returns are accepted within 30 days of delivery.");
  await field(page, "Your view of this file").fill("The warehouse applies 14 days in practice.");
  await button("Add your view").click();
  await visible("Your view was added");
  await visible("The warehouse applies 14 days in practice.");
  assert.deepEqual(mock.state.perceptionBodies.at(-1), { text: "The warehouse applies 14 days in practice.", scope: "item" });
  // A dev-token session downloads through a one-time link (its token is never in an address); a
  // member cannot erase a file that is not theirs.
  const popup = ctx.waitForEvent("page");
  await button("Download the original").click();
  await popup;
  const link = requests("POST", "/v1/files/f-policy/download-link");
  assert.equal(link.length, 1, "no one-time link was asked for");
  assert.equal(link[0].auth, "ann-token");
  await until(() => mock.log.some((r) => r.method === "GET" && r.path.startsWith("/v1/files/f-policy/content")), "the browser to fetch the file");
  const fetched = mock.log.find((r) => r.method === "GET" && r.path.startsWith("/v1/files/f-policy/content"));
  assert.match(fetched.path, /\?ticket=t-/);
  assert.equal(fetched.auth, "", "the browser sent a token");
  assert.ok(!fetched.path.includes("ann-token"), "the token is in the address");
  assert.equal(await button("Erase Returns policy.docx").count(), 0);
  // Erase sits under "..." now: a member has no "..." (no labels, no erase) on a file that is not theirs.
  assert.equal(await button("More actions").count(), 0, "a member is offered erase or labels on a file that is not theirs");
  assert.equal(await menuItem("Erase Returns policy.docx").count(), 0);
  assert.equal(await button("Share").count(), 0, "a company file offers sharing");
});

test("ui_vault_share_widens_only_after_a_confirmation", async () => {
  await openVault();
  await button("Open Draft pricing.csv").click();
  await visible("Only you");
  // One "Share" control (a popover on a wide window) over a searchable list of audiences, no column of buttons.
  assert.equal(await button("Share with the Sales team").count(), 0, "the list is open before Share is pressed");
  await button("Share", page).click();
  await field(page, "Search teams").waitFor({ state: "visible" });
  await field(page, "Search teams").fill("compa");
  assert.equal(await button("Share with the Sales team").count(), 0, "the search left the Sales team in the list");
  await button("Share with everyone in the company").click();
  await visible("Sharing can only widen who sees it");
  assert.equal(mock.state.shares, undefined, "it shared before the confirmation");
  await button("Keep it as it is").click();
  assert.ok(!(await body()).includes("Sharing can only widen who sees it"));
  assert.equal(mock.state.shares, undefined);
  await button("Share", page).click();
  await button("Share with the Sales team").click();
  await button("Confirm sharing with the Sales team").click();
  await visible("Shared with the Sales team");
  assert.deepEqual(mock.state.shares, [{ id: "f-draft", to: "team:team-sales" }]);
  await visible("People in the Sales team, and admins");
  // The team is done: its row has a check and takes no press; the company is still on offer.
  await button("Share", page).click();
  assert.equal(await button("Share with the Sales team").count(), 0);
  await page.locator('[aria-label="the Sales team, Can see it"]').waitFor({ state: "visible" });
  await button("Share with everyone in the company").click();
  await button("Confirm sharing with everyone in the company").click();
  await visible("Everyone in the company");
  assert.equal(mock.state.shares.length, 2);
  await until(async () => (await button("Share").count()) === 0, "the share control to go once everyone has the file");
});

test("ui_vault_share_is_a_sheet_on_a_phone", async () => {
  const phone = await browser.newContext({ viewport: { width: 393, height: 852 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true });
  const pg = await phone.newPage();
  pg.setDefaultTimeout(LONG);
  await signIn("ann-token", "/vault/f-draft", pg);
  await pg.getByText("Who can see it").first().waitFor({ state: "visible" });
  await button("Share", pg).click();
  await field(pg, "Search teams").waitFor({ state: "visible" });
  const box = await pg.getByRole("group", { name: "Share this file" }).boundingBox();
  // A sheet from the bottom: as wide as the screen and standing on its lower half.
  assert.ok(box.width >= 380, `not a sheet: ${JSON.stringify(box)}`);
  assert.ok(box.y > 852 * 0.4, `not at the bottom: ${JSON.stringify(box)}`);
  await button("Close", pg).last().click();
  await field(pg, "Search teams").waitFor({ state: "hidden" });
  await phone.close();
});

test("ui_vault_erase_asks_twice_and_says_what_happened", async () => {
  await openVault();
  await button("Open Draft pricing.csv").click();
  // Erase is under "..." in the file's header.
  await button("More actions").click();
  await menuItem("Erase Draft pricing.csv").click();
  await visible("This cannot be undone");
  assert.equal(filesLog("DELETE", "/v1/files/f-draft").length, 0, "it erased before the second press");
  await button("Keep it").click();
  assert.equal(filesLog("DELETE", "/v1/files/f-draft").length, 0);
  await button("More actions").click();
  await menuItem("Erase Draft pricing.csv").click();
  await button("Confirm erase of Draft pricing.csv").click();
  await visible("File erased");
  await visible("Erased for good");
  await visible("backups older than that must be allowed to expire");
  assert.equal(filesLog("DELETE", "/v1/files/f-draft").length, 1);
  await button("Back to the Vault").click();
  await visible("Returns policy.docx");
  assert.ok(!(await body()).includes("Draft pricing.csv"), "the erased file is still listed");
});

test("ui_vault_a_file_that_cannot_be_read_looks_like_one_that_does_not_exist", async () => {
  await signIn("ann-token", "/vault/f-salary");
  await visible("This file was not found");
  assert.ok(!(await body()).includes("Salary bands"), "its name leaked");
  const hidden = await body();
  await page.goto(mock.url + "/vault/f-nothing");
  await field(page, "Dev token").fill("ann-token");
  await page.getByRole("button", { name: "Sign in" }).click();
  await visible("This file was not found");
  assert.ok(hidden.includes("This file was not found"));
});

test("ui_vault_says_so_when_the_server_keeps_no_files", async () => {
  mock.state.noVault = true;
  await openVault();
  await visible("No file vault here");
});

// --- Files: list and file side by side, content search (spec 0195) -----------------------------------
const rowButton = (name, pg = page) => pg.getByRole("button", { name: `Open ${name}`, exact: true });
const historyLength = (pg = page) => pg.evaluate(() => history.length);
const pathOf = (pg = page) => new URL(pg.url()).pathname + new URL(pg.url()).search;

test("ui_files_two_panes_open_a_file_beside_the_list_and_the_address_keeps_the_filters_and_back_and_forward_work", async () => {
  await openVault();
  await visible("Draft pricing.csv");
  await pill("Sort: Newest").click();
  await menuItem("Name A to Z").click();
  await until(() => /\/vault\?sort=name$/.test(page.url()), "the sort in the address");
  const asked = listPaths().length;
  await rowButton("Returns policy.docx").click();
  await until(() => pathOf() === "/vault/f-policy?sort=name", "the file and the filters in the address");
  await visible("Who can see it");
  // The list is still there and was not asked for again; the open file's row is the selected one.
  await visible("Draft pricing.csv");
  await pill("Sort: Name").waitFor({ state: "visible" });
  assert.equal(listPaths().length, asked, "the list was loaded again for the open file");
  assert.equal(await rowButton("Returns policy.docx").getAttribute("aria-selected"), "true", "the open file's row is not marked selected");
  assert.notEqual(await rowButton("Draft pricing.csv").getAttribute("aria-selected"), "true");
  // Another row: one history entry each; back goes to the previous file, then to the list alone, and forward again.
  await rowButton("Draft pricing.csv").click();
  await until(() => pathOf() === "/vault/f-draft?sort=name", "the second file");
  await page.getByRole("group", { name: "Extracted text" }).getByText("price", { exact: true }).first().waitFor({ state: "visible" }); // the CSV is a table now
  await page.goBack();
  await until(() => pathOf() === "/vault/f-policy?sort=name", "back to the first file");
  await visible("Line 40:");
  await page.goBack();
  await until(() => pathOf() === "/vault?sort=name", "back to the list alone");
  await button("Close file").waitFor({ state: "hidden" });
  await visible("Draft pricing.csv");
  await page.goForward();
  await until(() => pathOf() === "/vault/f-policy?sort=name", "forward to the first file");
  await visible("Who can see it");
  // A filter changed with a file open keeps the file in the address.
  await pill("Type").click();
  await menuItem("Documents").click();
  await page.keyboard.press("Escape");
  await until(() => /^\/vault\/f-policy\?type=documents&sort=name$/.test(pathOf()), "the new filter next to the open file");
  // Closing returns to the full-width list, filters kept.
  await button("Close file").click();
  await until(() => pathOf() === "/vault?type=documents&sort=name", "the list alone");
  await button("Close file").waitFor({ state: "hidden" });
  const wide = await rowButton("Returns policy.docx").boundingBox();
  assert.ok(wide.width > 600, `the list did not take the full width: ${wide.width}`);
  // Escape closes an open file too.
  await rowButton("Returns policy.docx").click();
  await visible("Who can see it");
  const narrow = await rowButton("Returns policy.docx").boundingBox();
  assert.ok(narrow.width < wide.width * 0.7, "the list did not make room for the file");
  assert.ok(narrow.width > 280, "the list pane is too narrow to read");
  await page.keyboard.press("Escape");
  await until(() => pathOf() === "/vault?type=documents&sort=name", "Escape to close the file");
});

test("ui_files_a_deep_link_to_a_file_with_filters_opens_both_after_a_reload", async () => {
  await signIn("ann-token", "/vault/f-draft?q=pr&sort=name");
  await page.getByRole("group", { name: "Extracted text" }).getByText("price", { exact: true }).first().waitFor({ state: "visible" }); // the CSV is a table now
  await pill("Sort: Name").waitFor({ state: "visible" });
  assert.equal(await field(page, "Search files").inputValue(), "pr");
  assert.equal(await rowButton("Draft pricing.csv").getAttribute("aria-selected"), "true");
  assert.equal(pathOf(), "/vault/f-draft?q=pr&sort=name");
  await page.reload();
  await field(page, "Dev token").fill("ann-token");
  await page.getByRole("button", { name: "Sign in" }).click();
  await page.getByRole("group", { name: "Extracted text" }).getByText("price", { exact: true }).first().waitFor({ state: "visible" }); // the CSV is a table now
  assert.equal(pathOf(), "/vault/f-draft?q=pr&sort=name");
  // A file the person cannot read, beside a list: said in the pane, the list is unharmed.
  await page.goto(mock.url + "/vault/f-salary?sort=name");
  await field(page, "Dev token").fill("ann-token");
  await page.getByRole("button", { name: "Sign in" }).click();
  await visible("This file was not found");
  await visible("Draft pricing.csv");
});

test("ui_files_up_and_down_move_the_selection_without_adding_history", async () => {
  await signIn("ann-token", "/vault?sort=name");
  await visible("Draft pricing.csv");
  const order = (await rowsShown()).map((l) => l.replace(/^Open /, ""));
  assert.ok(order.length >= 4, "too few files to step through");
  await rowButton(order[1]).click();
  await visible("Who can see it");
  const id = (name) => mock.state.files.find((f) => f.name === name).id;
  await until(() => pathOf() === `/vault/${id(order[1])}?sort=name`, "the clicked file");
  const before = await historyLength();
  await page.keyboard.press("ArrowDown");
  await until(() => pathOf() === `/vault/${id(order[2])}?sort=name`, "the next file");
  assert.equal(await rowButton(order[2]).getAttribute("aria-selected"), "true");
  await page.keyboard.press("ArrowDown");
  await until(() => pathOf() === `/vault/${id(order[3])}?sort=name`, "the file after that");
  await page.keyboard.press("ArrowUp");
  await until(() => pathOf() === `/vault/${id(order[2])}?sort=name`, "up again");
  await page.keyboard.press("ArrowUp");
  await page.keyboard.press("ArrowUp");
  await until(() => pathOf() === `/vault/${id(order[0])}?sort=name`, "the first file");
  await page.keyboard.press("ArrowUp");
  await page.waitForTimeout(300);
  assert.equal(pathOf(), `/vault/${id(order[0])}?sort=name`, "the selection went past the first file");
  assert.equal(await historyLength(), before, "stepping through the files added history entries");
  // In the search box the arrow keys are the box's own.
  await field(page, "Search files").click();
  await page.keyboard.press("ArrowDown");
  await page.waitForTimeout(300);
  assert.equal(pathOf(), `/vault/${id(order[0])}?sort=name`, "an arrow key in the search box moved the selection");
  // An open filter menu keeps the arrow keys too.
  await pill("Sort: Name").focus();
  await page.keyboard.press("Enter");
  await menuItem("Newest first").waitFor({ state: "visible" });
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowDown");
  await page.waitForTimeout(300);
  assert.equal(pathOf(), `/vault/${id(order[0])}?sort=name`, "an arrow key in an open menu moved the selection");
  await page.keyboard.press("Escape");
  await menuItem("Newest first").waitFor({ state: "hidden" });
  assert.match(pathOf(), /^\/vault\/f-/, "Escape in a menu closed the file");
});

test("ui_files_on_a_phone_the_file_opens_as_a_sheet_over_the_list_and_the_list_is_as_it_was", async () => {
  // Enough files that the list scrolls.
  for (let i = 0; i < 25; i++) {
    mock.state.files.push({ id: `f-more-${i}`, name: `Extra ${String(i).padStart(2, "0")}.txt`, mime: "text/plain", uploader: "person-ann", placement: "personal", labels: [], size: 100,
      uploaded_at: `2026-11-${String(1 + (i % 25)).padStart(2, "0")}T09:00:00Z`, extraction: { state: "done", chars: 5, parts: 1 }, text: `extra text ${i}`, perceptions: [], knowledge: [], bytes: Buffer.from("x") });
  }
  const phone = await browser.newContext({ ...devices["iPhone 13"] });
  const pp = await phone.newPage();
  pp.setDefaultTimeout(LONG);
  await signIn("ann-token", "/vault?sort=name", pp);
  await rowButton("Broken export.xlsx", pp).waitFor({ state: "visible" });
  await pill("Sort: Name", pp).waitFor({ state: "visible" });
  const scrolled = () => pp.evaluate(() => Math.max(0, ...[...document.querySelectorAll("*")].map((e) => e.scrollTop)));
  await pp.mouse.move(200, 500);
  await pp.mouse.wheel(0, 700);
  await until(async () => (await scrolled()) > 300, "the list to scroll");
  const at = await scrolled();
  const visibleRow = await pp.evaluate(() => {
    const rows = [...document.querySelectorAll('[aria-label^="Open Extra"]')].filter((e) => { const r = e.getBoundingClientRect(); return r.top > 120 && r.bottom < 700; });
    return rows[0]?.getAttribute("aria-label") ?? null;
  });
  assert.ok(visibleRow, "no row in view after scrolling");
  // Tap where the row is (a locator's click would scroll the list to it first, which is not what a finger does).
  const rowAt = await pp.getByRole("button", { name: visibleRow, exact: true }).boundingBox();
  const tapRow = () => pp.touchscreen.tap(rowAt.x + rowAt.width / 2, rowAt.y + rowAt.height / 2);
  await tapRow();
  await pp.getByRole("region", { name: "File" }).waitFor({ state: "visible" });
  await pp.getByText("Who can see it").first().waitFor({ state: "visible" });
  assert.match(pathOf(pp), /^\/vault\/f-more-\d+\?sort=name$/);
  // The sheet is one history entry: back closes it and the list is where it was, with its filters.
  await pp.goBack();
  await pp.getByRole("region", { name: "File" }).waitFor({ state: "hidden" });
  await until(() => pathOf(pp) === "/vault?sort=name", "the list alone in the address");
  assert.ok(Math.abs((await scrolled()) - at) < 4, `the list moved: ${at} -> ${await scrolled()}`);
  await pill("Sort: Name", pp).waitFor({ state: "visible" });
  // Close by the button.
  // (the sheet that was just closed may still be sliding away and catch the first tap)
  for (let tries = 0; tries < 5 && !(await button("Close file", pp).isVisible()); tries++) {
    await tapRow();
    await pp.waitForTimeout(700);
  }
  await button("Close file", pp).waitFor({ state: "visible" });
  await button("Close file", pp).click();
  await pp.getByRole("region", { name: "File" }).waitFor({ state: "hidden" });
  await until(() => pathOf(pp) === "/vault?sort=name", "the list alone in the address");
  assert.ok(Math.abs((await scrolled()) - at) < 4, `the list moved after closing by the button: ${at} -> ${await scrolled()}`);
  await phone.close();
});

test("ui_files_search_looks_in_names_and_contents_and_shows_the_matched_passage", async () => {
  await openVault();
  await visible("Draft pricing.csv");
  assert.equal(await tab("Contents").count(), 0, "the Names/Contents/All control shows with no search");
  await field(page, "Search files").fill("delivery");
  await page.keyboard.press("Enter");
  // "delivery" is in the policy's text only: one hit, with the passage and its words marked.
  await rowButton("Returns policy.docx").waitFor({ state: "visible" });
  await countIs("1 file");
  await visible("returns are accepted within 30 days of delivery");
  assert.ok(!/[?&]in=/.test(listPaths().at(-1)), `an "in" was sent for All: ${listPaths().at(-1)}`);
  await tab("All").waitFor({ state: "visible" });
  assert.equal(await tab("All").getAttribute("aria-selected"), "true");
  // Names: no file is called that.
  await tab("Names").click();
  await visible("No files match");
  assert.match(listPaths().at(-1), /[?&]in=name(&|$)/);
  assert.match(pathOf(), /^\/vault\?q=delivery&in=name$/);
  await tab("Contents").click();
  await rowButton("Returns policy.docx").waitFor({ state: "visible" });
  assert.match(listPaths().at(-1), /[?&]in=content(&|$)/);
  assert.equal(pathOf(), "/vault?q=delivery&in=content");
  // A name hit shows no passage; Names finds it, Contents does not.
  await field(page, "Search files").fill("playbook");
  await page.keyboard.press("Enter");
  await visible("No files match");
  await tab("All").click();
  await rowButton("Sales playbook.md").waitFor({ state: "visible" });
  assert.ok(!(await body()).includes("Always confirm the rebate"), "a name hit showed a passage");
  // The words are marked in the passage (several words, any case).
  await field(page, "Search files").fill("REBATE writing");
  await page.keyboard.press("Enter");
  await visible("Always confirm the rebate in writing.");
  // The scope is in the address and survives a reload; the box shows the words.
  await field(page, "Search files").fill("delivery");
  await tab("Contents").click();
  await until(() => pathOf() === "/vault?q=delivery&in=content", "the scope in the address");
  await page.reload();
  await field(page, "Dev token").fill("ann-token");
  await page.getByRole("button", { name: "Sign in" }).click();
  await tab("Contents").waitFor({ state: "visible" });
  assert.equal(await tab("Contents").getAttribute("aria-selected"), "true");
  await rowButton("Returns policy.docx").waitFor({ state: "visible" });
  // Clearing the search puts the scope away.
  await button("Clear search").click();
  await until(() => pathOf() === "/vault", "the search cleared");
  assert.equal(await tab("Contents").count(), 0);
});

test("ui_files_a_server_that_only_searches_names_still_works_with_no_match_fields", async () => {
  mock.state.contentSearch = false;
  await openVault();
  await visible("Draft pricing.csv");
  await field(page, "Search files").fill("pric");
  await page.keyboard.press("Enter");
  await countIs("1 file");
  await rowButton("Draft pricing.csv").waitFor({ state: "visible" });
  // No passage and no error; the control is still offered and changes nothing the server does not understand.
  await field(page, "Search files").fill("delivery");
  await page.keyboard.press("Enter");
  await visible("No files match");
  assert.ok(!(await body()).includes("HTTP 4"), "an error was shown");
});

test("ui_an_erased_account_gets_one_clear_message_and_is_signed_out_on_any_request", async () => {
  await openVault();
  await visible("Draft pricing.csv");
  mock.state.personErased = true;
  await rowButton("Draft pricing.csv").click();
  await visible("This account was erased. Ask an administrator.");
  await field(page, "Dev token").waitFor({ state: "visible" });
  assert.equal(await page.getByText("This account was erased. Ask an administrator.").count(), 1, "the message is not shown exactly once");
  assert.ok(!(await body()).includes("person_erased"), "the code was shown to the person");
  // Signing in again as the erased person says the same, not a code.
  await field(page, "Dev token").fill("ann-token");
  await page.getByRole("button", { name: "Sign in" }).click();
  await visible("This account was erased. Ask an administrator.");
  assert.ok(!(await body()).includes("HTTP 403"));
});

test("ui_ask_attach_uploads_a_file_shows_it_on_the_turn_and_lists_it_as_a_source", async () => {
  await signIn("ann-token");
  await pickInto("Attach: upload a file", [doc("terms.txt", "Payment is due in 45 days.")]);
  await button("Remove terms.txt").waitFor({ state: "visible" });
  assert.equal(mock.state.uploads[0].placement, "personal");
  mock.releaseAsk();
  await ask("What do the terms say?");
  await until(() => askPaths().length === 1, "the ask");
  assert.equal(askPaths()[0].body.message, "What do the terms say?");
  assert.deepEqual(askPaths()[0].body.attachments, [mock.state.files.find((f) => f.name === "terms.txt").id]);
  // The chip moves from the composer to the turn; the answer cites it as A1.
  await visible("Payment is due in 45 days.");
  await visible("Read from");
  await button("Attached file A1: terms.txt", page).first().click();
  const panel = page.getByRole("region", { name: "Evidence" });
  await panel.waitFor({ state: "visible" });
  await panel.getByText("A1 · terms.txt").waitFor({ state: "visible" });
  // The next question carries no attachment unless one is added.
  await page.keyboard.press("Escape");
  await ask(Q.payment);
  await until(() => askPaths().length === 2, "the second ask");
  assert.equal(askPaths()[1].body.attachments, undefined);
});

test("ui_ask_attach_picks_a_file_from_the_vault_and_can_take_it_off", async () => {
  await signIn("ann-token");
  await button("Attach: pick from the Vault").click();
  await visible("Pick a file from the Vault");
  await field(page, "Search files").fill("returns");
  await page.keyboard.press("Enter");
  await until(async () => !(await body()).includes("Draft pricing.csv"), "the picker to narrow");
  await button("Attach Returns policy.docx").click();
  await button("Remove Returns policy.docx").waitFor({ state: "visible" });
  await button("Remove Returns policy.docx").click();
  await until(async () => (await button("Remove Returns policy.docx").count()) === 0, "the chip to go");
  assert.equal(askPaths().length, 0);
  // A file the person cannot read is not offered: the list is the server's.
  await button("Attach: pick from the Vault").click();
  assert.ok(!(await body()).includes("Salary bands"));
});

test("ui_ask_a_reader_without_access_sees_an_attachment_they_cannot_open_as_such", async () => {
  await signIn("ann-token");
  mock.releaseAsk();
  await pickInto("Attach: upload a file", [doc("private-notes.txt", "Our margin is 31 percent.")]);
  await button("Remove private-notes.txt").waitFor({ state: "visible" });
  await ask("What is our margin?");
  await visible("Our margin is 31 percent.");
  // Ann shares the conversation with Lea, who may not read the personal file.
  const thread = mock.state.threads.at(-1);
  thread.members["person-lea"] = "participant";
  const lea = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  const lp = await lea.newPage();
  lp.setDefaultTimeout(LONG);
  await signIn("lea-token", `/t/${thread.id}`, lp);
  await lp.getByText("An attachment you don't have access to").first().waitFor({ state: "visible" });
  const text = await lp.evaluate(() => document.body.innerText);
  assert.ok(!text.includes("private-notes.txt"), "the name of a file Lea cannot read was shown");
  await lea.close();
});

test("ui_interview_attach_shares_a_file_and_notes_it_in_the_conversation", async () => {
  await resumeActive();
  await pickInto("Attach: upload a file", [doc("notes.txt", "Suppliers sign off in week one.")]);
  await visible("Shared a file: notes.txt");
  assert.equal(mock.state.uploads[0].placement, "interview:iv-act");
  const item = mock.state.files.find((f) => f.name === "notes.txt");
  const posted = filesLog("POST", "/v1/interviews/iv-act/attachments");
  assert.equal(posted.length, 1);
  assert.deepEqual(posted[0].body, { item: item.id });
  // A file from the Vault is shared the same way.
  await button("Attach: pick from the Vault").click();
  await button("Attach Returns policy.docx").click();
  await visible("Shared a file: Returns policy.docx");
  assert.equal(filesLog("POST", "/v1/interviews/iv-act/attachments").length, 2);
});

test("ui_conflict_add_evidence_attaches_a_file_to_one_side", async () => {
  await signIn("ann-token");
  await nav("Conflicts");
  await visible("Contoso payment terms disagree");
  await pickInto("Add evidence: upload a file", [doc("contract-page.txt", "Net 30 per clause 4.")]);
  await visible("contract-page.txt");
  const item = mock.state.files.find((f) => f.name === "contract-page.txt");
  const posted = filesLog("POST", "/v1/conflicts/conflict-1/evidence");
  assert.equal(posted.length, 1);
  assert.deepEqual(posted[0].body, { item: item.id, side: "claim-a" });
});


test("ui_vault_screenshots_are_written", async () => {
  const shot = (name, pg = page) => pg.screenshot({ path: path.join(shotDir, name) });
  const settle = (pg = page) => pg.waitForTimeout(500);
  await openVault();
  await pickInto("Upload files", [doc("pending-contract.pdf", "contract bytes", "application/pdf")]);
  await visible("Reading…");
  await settle();
  await shot("vault.png");
  await button("Open Returns policy.docx").click();
  await visible("Who can see it");
  await settle();
  await shot("vault-item.png");
  // A question with a file attached, answered from it, with the evidence panel open.
  await nav("Ask");
  await pickInto("Attach: upload a file", [doc("terms.txt", "Payment is due in 45 days.")]);
  await button("Remove terms.txt").waitFor({ state: "visible" });
  await settle();
  await shot("ask-attach.png");
  mock.releaseAsk();
  await ask("What do the terms say?");
  await visible("Read from");
  await button("Attached file A1: terms.txt").first().click();
  await page.getByRole("region", { name: "Evidence" }).waitFor({ state: "visible" });
  await settle();
  await shot("ask-attachment-evidence.png");
  // The phone layout.
  const phone = await browser.newContext({ ...devices["iPhone 13"] });
  const pp = await phone.newPage();
  pp.setDefaultTimeout(LONG);
  await signIn("ann-token", "/vault", pp);
  await pp.getByText("Draft pricing.csv").first().waitFor({ state: "visible" });
  await settle(pp);
  await shot("vault-phone.png", pp);
  await phone.close();
});

test("ui_screenshots_are_written", async () => {
  const shot = (name, pg = page) => pg.screenshot({ path: path.join(shotDir, name) });
  const settle = (pg = page) => pg.waitForTimeout(500); // fades and slides finish
  await signIn("ann-token");
  await visible("What do people disagree about?");
  await settle();
  await shot("ask-empty.png");
  await ask(Q.default);
  mock.releaseTools();
  await visible("Checking for disagreements");
  await settle();
  await shot("ask-working.png");
  mock.releaseAsk();
  await visible("Medium confidence");
  await settle();
  await shot("ask-answered.png");
  await button("Citation 2").click();
  await page.getByRole("region", { name: "Evidence" }).waitFor({ state: "visible" });
  await settle();
  await shot("ask-evidence.png");
  await page.keyboard.press("Escape");
  await button("New question").click();
  await ask(Q.payment);
  await visible("People disagree about this");
  await settle();
  await shot("ask-disagreement.png");
  await button("New question").click();
  await ask(Q.views);
  await visible("Based on people's impressions, not measured facts");
  await settle();
  await shot("ask-views-only.png");
  await button("New question").click();
  await ask(Q.notAnswering);
  await visible("What's recorded doesn't answer this.");
  await settle();
  await shot("ask-unanswered-reason.png");
  // Interview.
  await nav("Interviews");
  await field(page, "Topic").fill("How Contoso pays");
  await button("Start interview").click();
  await visible("how does Contoso usually pay");
  await field(page, "Your reply").fill("They pay in 30 days, usually on the last day.");
  await page.keyboard.press("Enter");
  await visible("When a payment is late");
  await field(page, "Your reply").fill("Late payments go to the account manager first.");
  await button("Confidential").click();
  await settle();
  await shot("interview.png");
  // Lead screens.
  mock.addSecondConflict();
  await page.getByRole("button", { name: "Sign out" }).count(); // (menu is closed; nothing to do)
  const lead = await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 });
  const lp = await lead.newPage();
  lp.setDefaultTimeout(LONG);
  await signIn("lea-token", "/", lp);
  await button("Conflicts", lp).click();
  await lp.getByText("Fabrikam delivery lead time disagrees").first().waitFor({ state: "visible" });
  await settle(lp);
  await shot("conflicts.png", lp);
  await button("Ontology", lp).click();
  await button("Review ontology/add-renewal", lp).click();
  await lp.getByText("- type Legacy").first().waitFor({ state: "visible" });
  await settle(lp);
  await shot("ontology-proposal.png", lp);
  await button("Ledger", lp).click();
  await lp.getByText("Synced 14 accounts from Salesforce").first().waitFor({ state: "visible" });
  await settle(lp);
  await shot("ledger.png", lp);
  await lead.close();
  // Dark.
  const dark = await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2, colorScheme: "dark" });
  const dp = await dark.newPage();
  dp.setDefaultTimeout(LONG);
  mock.releaseAsk();
  await signIn("ann-token", "/", dp);
  await ask(Q.default, dp);
  await dp.getByText("Medium confidence").first().waitFor({ state: "visible" });
  await settle(dp);
  await shot("ask-answered-dark.png", dp);
  await dark.close();
  // Phone, emulated by name.
  const phone = await browser.newContext({ ...devices["iPhone 14"] });
  const pp = await phone.newPage();
  pp.setDefaultTimeout(LONG);
  await signIn("ann-token", "/", pp);
  await ask(Q.default, pp);
  await pp.getByText("Medium confidence").first().waitFor({ state: "visible" });
  await settle(pp);
  await shot("ask-answered-mobile.png", pp);
  await phone.close();

  // Spec 0033: threads, the capture offer, memory, sharing, hidden turns.
  mock.reset();
  mock.releaseAsk();
  const ann = await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 });
  const ap = await ann.newPage();
  ap.setDefaultTimeout(LONG);
  await signIn("ann-token", "/", ap);
  await ask(Q.contoso, ap);
  await ap.getByText("Contoso has been a customer since 2019").first().waitFor({ state: "visible" });
  await ask(Q.followUp, ap);
  await ap.getByText("Contoso earns a 3% volume rebate").first().waitFor({ state: "visible" });
  await ap.getByText("Read as: What is Contoso's rebate?").first().waitFor({ state: "visible" });
  await settle(ap);
  await shot("thread-follow-up.png", ap);
  await recent("Contoso renewal terms", ap).click();
  await ap.getByText("Save this to company knowledge?").first().waitFor({ state: "visible" });
  await settle(ap);
  await shot("capture-offer.png", ap);
  await button("Share", ap).click();
  await ap.getByText("Share this conversation").first().waitFor({ state: "visible" });
  await ap.getByText("Sam Ortega").first().waitFor({ state: "visible" });
  await settle(ap);
  await shot("share.png", ap);
  await ap.keyboard.press("Escape");
  await recent("Meridian renewal pricing", ap).click();
  await ap.getByText("You don't have access to this answer").first().waitFor({ state: "visible" });
  await settle(ap);
  await shot("hidden-turn.png", ap);
  await button("Memory", ap).click();
  await ap.getByText("Prefers amounts in US dollars.").first().waitFor({ state: "visible" });
  await settle(ap);
  await shot("memory.png", ap);
  await ann.close();
  const darkMem = await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2, colorScheme: "dark" });
  const dm = await darkMem.newPage();
  dm.setDefaultTimeout(LONG);
  await signIn("ann-token", "/memory", dm);
  await dm.getByText("Prefers amounts in US dollars.").first().waitFor({ state: "visible" });
  await settle(dm);
  await shot("memory-dark.png", dm);
  await darkMem.close();
  const phone2 = await browser.newContext({ ...devices["iPhone 14"] });
  const p2 = await phone2.newPage();
  p2.setDefaultTimeout(LONG);
  mock.releaseAsk();
  await signIn("ann-token", "/", p2);
  await ask(Q.statement, p2);
  await p2.getByText("Save this to company knowledge?").first().waitFor({ state: "visible" });
  await settle(p2);
  await shot("capture-offer-mobile.png", p2);
  await phone2.close();

  // Spec 0038: Settings > Models and the model on an answer.
  mock.reset();
  const saved = { preset: "openai", base_url: "https://api.openai.com", model: "gpt-6.2-astra", covered_by_agreement: false, updated_at: "2026-12-02T09:00:00Z", updated_by: "person-lea" };
  mock.state.models.settings = saved;
  mock.state.models.keySet = true;
  const adminCtx = await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 });
  const sp = await adminCtx.newPage();
  sp.setDefaultTimeout(LONG);
  await signIn("lea-token", "/settings/models", sp);
  await sp.getByText("Provider examples").first().waitFor({ state: "visible" });
  await settle(sp);
  await shot("settings-models.png", sp);
  mock.state.models.settings = null;
  mock.state.models.keySet = false;
  await adminCtx.close();
  const formCtx = await browser.newContext({ viewport: { width: 1440, height: 1100 }, deviceScaleFactor: 2 });
  const fp = await formCtx.newPage();
  fp.setDefaultTimeout(LONG);
  await signIn("lea-token", "/settings/models", fp);
  await preset("OpenAI", fp).click();
  await apiKeyField(fp).fill(FAKE_KEY);
  await button("Test connection", fp).click();
  await fp.getByText("Responded in 820 ms with structured output").first().waitFor({ state: "visible" });
  await settle(fp);
  await shot("settings-models-form.png", fp);
  await formCtx.close();
  mock.state.models.settings = saved;
  mock.state.models.keySet = true;
  const darkAdmin = await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2, colorScheme: "dark" });
  const da = await darkAdmin.newPage();
  da.setDefaultTimeout(LONG);
  await signIn("lea-token", "/settings/models", da);
  await da.getByText("Provider examples").first().waitFor({ state: "visible" });
  await settle(da);
  await shot("settings-models-dark.png", da);
  await darkAdmin.close();
  const attr = await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 });
  const tp = await attr.newPage();
  tp.setDefaultTimeout(LONG);
  mock.releaseAsk();
  await signIn("ann-token", "/", tp);
  await ask(Q.default, tp);
  await tp.getByText("Answered with gpt-6.2-astra").first().waitFor({ state: "visible" });
  await settle(tp);
  await shot("answer-model-attribution.png", tp);
  await attr.close();
  mock.state.models.settings = null;
  mock.state.models.keySet = false;
  const phone3 = await browser.newContext({ ...devices["iPhone 14"] });
  const p3 = await phone3.newPage();
  p3.setDefaultTimeout(LONG);
  await signIn("lea-token", "/settings/models", p3);
  await preset("Self-hosted", p3).click();
  await p3.getByText("needs no agreement").first().waitFor({ state: "visible" });
  await p3.mouse.move(200, 500);
  await p3.mouse.wheel(0, 1150);
  await p3.mouse.move(2, 2);
  await settle(p3);
  await shot("settings-models-mobile.png", p3);
  await phone3.close();

  // Spec 0040: the sign-in card with a provider, and a refused sign-in.
  mock.reset();
  Object.assign(mock.state.auth, { oidc: true, devTokens: false, name: "Google" });
  const inCtx = await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 });
  const ip = await inCtx.newPage();
  ip.setDefaultTimeout(LONG);
  await ip.goto(mock.url + "/");
  await button("Continue with Google", ip).waitFor({ state: "visible" });
  await settle(ip);
  await shot("signin-oidc.png", ip);
  mock.state.auth.refuse = "not_provisioned";
  const refusedTab = inCtx.waitForEvent("page");
  await button("Continue with Google", ip).click();
  const rp = await refusedTab;
  rp.setDefaultTimeout(LONG);
  await rp.setViewportSize({ width: 1440, height: 900 });
  await rp.getByText("Your administrator has not added you to this workspace yet.", { exact: false }).first().waitFor({ state: "visible" });
  await settle(rp);
  await shot("signin-refused.png", rp);
  await inCtx.close();
});

// ---------------------------------------------------------------------------------------
// Spec 0101: customisations applied from `effective`, the Customise screen, the dev panel.

const PERSONAL = (ann) => ({ author: ann });
const css = (loc, prop) => loc.evaluate((el, p) => getComputedStyle(el)[p], prop);
const customLog = (method, p) => mock.log.filter((r) => r.method === method && (typeof p === "string" ? r.path === p : p.test(r.path)));
const boxOf = (loc) => loc.first().boundingBox();
const tab = (name, pg = page) => pg.getByRole("tab", { name, exact: true });
/** A keyboard chord as Playwright writes it. */
const press = (keys) => page.keyboard.press(keys);
const ACCENT = "rgb(214, 51, 108)";

test("ui_custom_theme_and_settings_are_applied_from_effective", async () => {
  mock.seedItem({ kind: "theme", name: "Pink", scope: "personal", author: "person-ann", content: { light: { accent: "#D6336C" }, dark: { accent: "#00AA55" }, theme: { "radius-card": "2px" } } });
  mock.seedItem({ kind: "settings", name: "Large and compact", scope: "personal", author: "person-ann", content: { text_size: "large", density: "compact", theme_mode: "light" } });
  await signIn("ann-token");
  await visible("What would you like to know, Ann?");
  assert.equal(customLog("GET", "/v1/custom/effective").length, 1, "effective is read once after sign-in");
  await until(async () => (await css(button("New question"), "backgroundColor")) === ACCENT, "the accent colour");
  // Text size: 15 points at "medium" becomes 17.5 at "large".
  const label = page.getByText("Interviews", { exact: true }).first();
  assert.equal(await css(label, "fontSize"), "17.5px");
  // Density: the 36-point "New question" button is 30 when compact.
  assert.equal(Math.round((await boxOf(button("New question"))).height), 30);
});

test("ui_custom_theme_mode_dark_uses_the_dark_tokens_and_light_the_light_ones", async () => {
  mock.seedItem({ kind: "theme", name: "Pink", scope: "personal", author: "person-ann", content: { light: { accent: "#D6336C" }, dark: { accent: "#00AA55" } } });
  const s = mock.seedItem({ kind: "settings", name: "Dark", scope: "personal", author: "person-ann", content: { theme_mode: "dark" } });
  await signIn("ann-token");
  await until(async () => (await css(button("New question"), "backgroundColor")) === "rgb(0, 170, 85)", "the dark accent");
  // The same person, switching the setting to light, gets the light accent without a reload.
  s.content = { theme_mode: "light" };
  await nav("Ask");
  await page.getByRole("button", { name: "Account menu for Ann" }).click();
  await page.getByRole("menuitem", { name: "Customise" }).click();
  await visible("In effect now");
  await until(async () => (await css(button("New question"), "backgroundColor")) === ACCENT, "the light accent");
});

test("ui_custom_start_screen_applies_only_to_the_root_address_and_sidebar_starts_collapsed", async () => {
  mock.seedItem({ kind: "settings", name: "Start", scope: "personal", author: "person-ann", content: { start_screen: "vault", sidebar_collapsed: true } });
  await signIn("ann-token", "/");
  await visible("Upload files");
  assert.match(page.url(), /\/vault$/);
  await button("Expand sidebar").waitFor({ state: "visible" });
  // A link to another screen is honoured.
  await signIn("ann-token", "/memory");
  await visible("Remember things about me");
  assert.match(page.url(), /\/memory$/);
});

test("ui_custom_enter_sends_can_be_turned_off", async () => {
  mock.seedItem({ kind: "settings", name: "Careful", scope: "personal", author: "person-ann", content: { send_on_enter: false } });
  await signIn("ann-token");
  mock.releaseAsk();
  await composer().click();
  await page.keyboard.type("first line");
  await page.keyboard.press("Enter");
  await page.keyboard.type("second line");
  assert.equal(askPaths().length, 0, "Enter sent");
  assert.equal(await composer().inputValue(), "first line\nsecond line");
  await visible("Enter for a new line");
  await page.keyboard.press("Control+Enter");
  await until(() => askPaths().length === 1, "the request");
  assert.equal(askPaths()[0].body.message, "first line\nsecond line");
});

test("ui_custom_reduce_motion_stops_the_pulse", async () => {
  const pulsing = () => page.evaluate(() => [...document.querySelectorAll("*")].filter((e) => getComputedStyle(e).animationName.includes("pulse")).length);
  mock.releaseTools();
  mock.seedItem({ kind: "settings", name: "Still", scope: "personal", author: "person-ann", content: { reduce_motion: true } });
  await signIn("ann-token");
  await ask(Q.default);
  await visible("Following connections");
  await page.waitForTimeout(300);
  assert.equal(await pulsing(), 0, "something still pulses");
  // The same working step pulses when the setting is off.
  mock.state.custom.items.length = 0;
  await signIn("ann-token");
  await ask(Q.default);
  await visible("Following connections");
  await until(async () => (await pulsing()) > 0, "the pulse of a working step");
});

const CHORDS = {
  "nav.ask": "alt+1", "nav.interview": "alt+2", "nav.vault": "alt+3", "nav.questions": "alt+4", "nav.conflicts": "alt+5",
  "nav.ontology": "alt+6", "nav.ledger": "alt+7", "nav.memory": "alt+8", "nav.settings": "alt+9",
  "thread.new": "alt+n", "composer.focus": "alt+c", "sidebar.toggle": "alt+s", "evidence.toggle": "alt+e",
};
const playwrightChord = (c) => c.split("+").map((p) => (p === "alt" ? "Alt" : p.length === 1 ? p : p)).join("+");

test("ui_custom_every_command_the_server_lists_does_its_action", async () => {
  mock.seedItem({ kind: "keys", name: "All", scope: "personal", author: "person-lea", content: CHORDS });
  await signIn("lea-token");
  await visible("What would you like to know, Lea?");
  await page.locator("body").click({ position: { x: 700, y: 20 } }); // the page holds the keyboard
  const at = () => new URL(page.url()).pathname;
  const go = async (id, where) => {
    await press(playwrightChord(CHORDS[id]));
    await until(() => at() === where, `${id} to reach ${where} (at ${at()})`);
  };
  await go("nav.vault", "/vault");
  await go("nav.interview", "/interview");
  await go("nav.questions", "/questions");
  await go("nav.conflicts", "/conflicts");
  await go("nav.ontology", "/ontology");
  await go("nav.ledger", "/ledger");
  await go("nav.memory", "/memory");
  await go("nav.settings", "/settings/models"); // an admin's Settings is the models page
  await go("nav.ask", "/ask");
  // thread.new: from Vault to an empty Ask.
  await go("nav.vault", "/vault");
  await go("thread.new", "/ask");
  await visible("What would you like to know, Lea?");
  // composer.focus: from another screen to the composer, with the keyboard in it.
  await go("nav.memory", "/memory");
  await go("composer.focus", "/ask");
  await until(() => page.evaluate(() => document.activeElement?.getAttribute("aria-label") === "Question"), "the composer to hold the keyboard");
  // sidebar.toggle: the sidebar becomes the icon rail and back.
  await press("Alt+s");
  await button("Expand sidebar").waitFor({ state: "visible" });
  await press("Alt+s");
  await button("Collapse sidebar").waitFor({ state: "visible" });
  // evidence.toggle: opens the evidence of the newest answer and closes it.
  await ask(Q.default);
  mock.releaseAsk();
  await visible("Medium confidence");
  await page.locator("body").click({ position: { x: 700, y: 20 } });
  await press("Alt+e");
  await page.getByRole("region", { name: "Evidence" }).waitFor({ state: "visible" });
  await press("Alt+e");
  await page.getByRole("region", { name: "Evidence" }).waitFor({ state: "hidden" });
});

test("ui_custom_a_rebound_chord_replaces_the_built_in_one_and_unbinding_removes_it", async () => {
  mock.seedItem({ kind: "keys", name: "Mine", scope: "personal", author: "person-ann", content: { "composer.focus": "alt+k" } });
  await signIn("ann-token", "/memory");
  await visible("Remember things about me");
  await press("/");
  await page.waitForTimeout(400);
  assert.match(page.url(), /\/memory$/, "the old chord still works");
  await press("Alt+k");
  await until(() => /\/ask$/.test(page.url()), "the new chord");
  // Unbound: "/" does nothing either.
  mock.state.custom.items.length = 0;
  mock.seedItem({ kind: "keys", name: "None", scope: "personal", author: "person-ann", content: { "composer.focus": null } });
  await signIn("ann-token", "/memory");
  await visible("Remember things about me");
  await press("/");
  await page.waitForTimeout(400);
  assert.match(page.url(), /\/memory$/);
});

test("ui_custom_a_layout_rearranges_the_shell_and_never_leaves_a_screen_blank", async () => {
  // The sidebar on the right, 300 wide.
  mock.seedItem({ kind: "layout", name: "Right", scope: "personal", author: "person-ann", content: { root: { id: "main", direction: "row", children: [{ id: "ask", grow: 1 }, { id: "sidebar", size: 300 }] } } });
  await signIn("ann-token");
  await visible("What would you like to know, Ann?");
  const side = await boxOf(button("New question"));
  const q = await boxOf(composer());
  assert.ok(side.x > q.x + q.width / 2, `the sidebar is not on the right: ${JSON.stringify([side, q])}`);
  const width = await page.evaluate(() => {
    const el = [...document.querySelectorAll('[aria-label="Main"]')][0];
    return el?.getBoundingClientRect().width;
  });
  assert.ok(Math.abs(width - (300 - 16)) < 3, `sidebar width ${width}`);
  // The screen the tree does not name still shows.
  await nav("Vault");
  await visible("Upload files");
  await nav("Ask");
  // Neither a sidebar nor a top bar: the top bar is added, so the menu and the account stay reachable.
  mock.state.custom.items.length = 0;
  mock.seedItem({ kind: "layout", name: "Bare", scope: "personal", author: "person-ann", content: { root: { id: "main", children: [{ id: "ask", grow: 1 }] } } });
  await signIn("ann-token");
  await button("Open menu").waitFor({ state: "visible" });
  await visible("What would you like to know, Ann?");
});

test("ui_custom_a_layout_with_the_evidence_panel_placed_draws_it_there", async () => {
  mock.seedItem({ kind: "layout", name: "Evidence left", scope: "personal", author: "person-ann", content: { root: { id: "main", direction: "row", children: [{ id: "sidebar" }, { id: "evidence" }, { id: "thread", grow: 1 }] } } });
  await signIn("ann-token");
  await ask(Q.default);
  mock.releaseAsk();
  await visible("Medium confidence");
  await button("Citation 2").click();
  const panel = page.getByRole("region", { name: "Evidence" });
  await panel.waitFor({ state: "visible" });
  const p = await boxOf(panel);
  const c = await boxOf(composer());
  assert.ok(p.x < c.x, `the evidence panel is not left of the conversation: ${JSON.stringify([p, c])}`);
});

test("ui_custom_a_skipped_item_is_reported_and_the_app_still_renders", async () => {
  mock.seedItem({ kind: "settings", name: "Broken", scope: "personal", author: "person-ann", content: { density: "huge" } });
  mock.seedItem({ kind: "theme", name: "Pink", scope: "personal", author: "person-ann", content: { light: { accent: "#D6336C" } } });
  await signIn("ann-token");
  await visible("What would you like to know, Ann?");
  await until(async () => (await css(button("New question"), "backgroundColor")) === ACCENT, "the valid item to apply");
  await page.getByRole("button", { name: "Account menu for Ann" }).click();
  await page.getByRole("menuitem", { name: "Customise" }).click();
  await visible("1 item is not applied");
  await visible("Broken (settings, mine)");
  await visible("/content/density: not one of the allowed values");
  // Everything else is as it was.
  assert.equal(await css(button("New question"), "backgroundColor"), ACCENT);
});

test("ui_custom_effective_that_fails_keeps_the_last_good_values_and_says_why", async () => {
  mock.state.custom.effectiveFails = 2; // sign-in, and again when Customise opens
  await signIn("ann-token");
  await visible("What would you like to know, Ann?"); // the shell is not broken
  await page.getByRole("button", { name: "Account menu for Ann" }).click();
  await page.getByRole("menuitem", { name: "Customise" }).click();
  await visible("Your customisations could not be read just now");
  await visible("The app keeps working with the last good values");
  await button("Try again").first().click();
  await visible("Match my system");
  await page.getByText("could not be read just now").first().waitFor({ state: "hidden" });
  // A theme applied once stays when a later read fails.
  mock.seedItem({ kind: "theme", name: "Pink", scope: "personal", author: "person-ann", content: { light: { accent: "#D6336C" } } });
  await signIn("ann-token");
  await until(async () => (await css(button("New question"), "backgroundColor")) === ACCENT, "the theme");
  mock.state.custom.effectiveFails = 1;
  await page.getByRole("button", { name: "Account menu for Ann" }).click();
  await page.getByRole("menuitem", { name: "Customise" }).click();
  await visible("Your customisations could not be read just now");
  assert.equal(await css(button("New question"), "backgroundColor"), ACCENT, "the last good theme was dropped");
});

// ---- The Customise screen

const puts = () => customLog("PUT", /^\/v1\/custom\/items\/[^/]+$/);
const openCustomise = async (who = "Ann") => {
  await page.getByRole("button", { name: `Account menu for ${who}` }).click();
  await page.getByRole("menuitem", { name: "Customise" }).click();
  await visible("In effect now");
};
const editor = (pg = page) => pg.getByRole("group", { name: "Editor", exact: true });

test("ui_customise_shows_what_is_in_effect_and_where_each_part_comes_from", async () => {
  mock.seedItem({ kind: "settings", name: "Org default", scope: "org", author: "person-lea", content: { density: "compact", text_size: "large" } });
  mock.seedItem({ kind: "settings", name: "Mandatory text", scope: "org", author: "person-lea", mandatory: true, content: { text_size: "small" } });
  mock.seedItem({ kind: "settings", name: "Mine", scope: "personal", author: "person-ann", content: { reduce_motion: true } });
  mock.seedItem({ kind: "theme", name: "Rose", scope: "personal", author: "person-ann", content: { light: { accent: "#D6336C" } } });
  await signIn("ann-token");
  await openCustomise();
  const inEffect = page.getByRole("list", { name: "Settings in effect" });
  await inEffect.waitFor({ state: "visible" });
  const t = await inEffect.innerText();
  assert.match(t, /Text size\s+Small\s+Organisation \(required\): Mandatory text/);
  assert.match(t, /Density\s+Compact\s+Organisation default: Org default/);
  assert.match(t, /Reduce motion[\s\S]*Mine: Mine/);
  assert.match(t, /Colour mode\s+Match my system\s+Built-in/);
  // The other kinds say the same.
  await tab("Keys").click();
  await page.getByRole("list", { name: "Keys in effect" }).waitFor({ state: "visible" });
  await tab("Theme").click();
  await page.getByRole("list", { name: "Theme tokens in effect" }).waitFor({ state: "visible" });
});

test("ui_customise_edit_previews_before_saving_and_reverts_to_the_last_saved", async () => {
  await signIn("ann-token");
  await openCustomise();
  await tab("Theme").click();
  await button("New theme").click();
  await field(page, "Name").fill("Rose");
  await field(page, "Light accent").fill("#D6336C");
  // Previewed at once, saved nowhere.
  await until(async () => (await css(button("New question"), "backgroundColor")) === ACCENT, "the preview");
  assert.equal(puts().length, 0);
  await button("Discard").click();
  await until(async () => (await css(button("New question"), "backgroundColor")) !== ACCENT, "the preview to go");
  // Saved: a PUT without If-Match.
  await button("New theme").click();
  await field(page, "Name").fill("Rose");
  await field(page, "Light accent").fill("#D6336C");
  const reads = customLog("GET", "/v1/custom/effective").length;
  await button("Save").click();
  await until(() => puts().length === 1, "the first save");
  await until(() => customLog("GET", "/v1/custom/effective").length > reads, "effective to be read again after the save");
  assert.ok(!puts()[0].ifMatch, "a create sent If-Match");
  assert.deepEqual(puts()[0].body, { kind: "theme", name: "Rose", scope: "personal", content: { light: { accent: "#D6336C" } } });
  await page.getByRole("group", { name: "My theme: Rose" }).waitFor({ state: "visible" });
  // Edit it: the change previews, Revert puts the saved copy back, Save sends If-Match: 1.
  await button("Edit Rose").click();
  // The editor shows the saved copy first; typing before that would be overwritten by it.
  await until(async () => (await field(page, "Light accent").inputValue().catch(() => "")) === "#D6336C", "the editor to show the saved copy");
  await field(page, "Light accent").fill("#00AA55");
  await until(async () => (await css(button("New question"), "backgroundColor")) === "rgb(0, 170, 85)", "the edit preview");
  await button("Revert to last saved").click();
  await until(async () => (await css(button("New question"), "backgroundColor")) === ACCENT, "the saved copy");
  assert.equal(await field(page, "Light accent").inputValue(), "#D6336C");
  await field(page, "Light accent").fill("#00AA55");
  await button("Save").click();
  await until(() => puts().length === 2, "the second save");
  assert.equal(puts()[1].ifMatch, "1");
  await visible("Version 2");
});

test("ui_customise_a_refusal_names_its_path_and_invalid_json_blocks_saving", async () => {
  await signIn("ann-token");
  await openCustomise();
  await tab("Theme").click();
  await button("New theme").click();
  await field(page, "Name").fill("Bad");
  await field(page, "Light accent").fill("red");
  await button("Save").click();
  await visible("/content/light/accent");
  assert.equal(await field(page, "Light accent").inputValue(), "red", "the form lost the person's text");
  await closeEditorAndLayout();
  // Layout: a duplicate id is refused at its path.
  await field(page, "Name").fill("Dup");
  const doc = { root: { id: "main", direction: "row", children: [{ id: "sidebar" }, { id: "sidebar" }] } };
  await field(page, "Layout JSON").fill(JSON.stringify(doc));
  await button("Save").click();
  await visible("At /content/root/children/1/id");
  // Not JSON: nothing is sent and Save is off.
  const before = puts().length;
  await field(page, "Layout JSON").fill("{ not json");
  await visible("Nothing is previewed until it is valid.");
  assert.equal(await button("Save").isDisabled(), true);
  assert.equal(puts().length, before);
});
async function closeEditorAndLayout() {
  await button("Close").click();
  await tab("Layout").click();
  await button("New layout").click();
}

test("ui_customise_a_layout_previews_only_when_asked_and_keeps_typing_focus", async () => {
  await signIn("ann-token");
  await openCustomise();
  await tab("Layout").click();
  await button("New layout").click();
  await field(page, "Name").fill("Right");
  await button("Insert an example").click();
  const area = field(page, "Layout JSON");
  await area.click();
  await page.keyboard.type(" ");
  assert.equal(await page.evaluate(() => document.activeElement?.getAttribute("aria-label")), "Layout JSON");
  await button("Preview this layout").click();
  await button("Stop previewing").waitFor({ state: "visible" });
  await area.click();
  await page.keyboard.type(" ");
  // A text edit turns the preview off again.
  await button("Preview this layout").waitFor({ state: "visible" });
});

test("ui_customise_share_with_a_team_and_a_member_turns_it_on_and_off", async () => {
  mock.seedItem({ kind: "theme", name: "Rose", scope: "personal", author: "person-ann", content: { light: { accent: "#D6336C" } } });
  await signIn("ann-token");
  await openCustomise();
  await tab("Theme").click();
  await button("Edit Rose").click();
  await button("Share", page).click();
  await button("Share with Sales").click();
  const shares = customLog("POST", /^\/v1\/custom\/items\/[^/]+\/share$/);
  await until(() => shares.length === 1 || customLog("POST", /\/share$/).length === 1, "the share");
  assert.deepEqual(customLog("POST", /\/share$/)[0].body, { team: "team-sales" });
  // Dan is in the team: he sees it, off, labelled with who and which team, and turns it on.
  const dan = await ctx.newPage();
  dan.setDefaultTimeout(LONG);
  await signIn("dan-token", "/", dan);
  await dan.getByRole("button", { name: "Account menu for Dan" }).click();
  await dan.getByRole("menuitem", { name: "Customise" }).click();
  await tab("Theme", dan).click();
  const use = dan.getByRole("switch", { name: "Use Rose from Sales" });
  await use.waitFor({ state: "visible" });
  assert.equal(await use.isChecked(), false);
  await use.click();
  await until(() => customLog("POST", /\/enable$/).length === 1, "enable");
  await until(async () => (await css(button("New question", dan), "backgroundColor")) === ACCENT, "the team theme");
  await use.click();
  await until(() => customLog("POST", /\/disable$/).length === 1, "disable");
  await until(async () => (await css(button("New question", dan), "backgroundColor")) !== ACCENT, "the team theme to go");
});

test("ui_customise_a_mandatory_item_is_shown_locked_and_wins", async () => {
  mock.seedItem({ kind: "theme", name: "Brand", scope: "org", author: "person-lea", mandatory: true, content: { light: { accent: "#D6336C" } } });
  mock.seedItem({ kind: "theme", name: "Mine", scope: "personal", author: "person-ann", content: { light: { accent: "#00AA55" } } });
  await signIn("ann-token");
  await until(async () => (await css(button("New question"), "backgroundColor")) === ACCENT, "the mandatory accent");
  await openCustomise();
  await tab("Theme").click();
  await visible("Required by your organisation");
  const lock = page.getByRole("switch", { name: "Brand is required by your organisation" });
  await lock.waitFor({ state: "visible" });
  assert.equal(await lock.isDisabled(), true);
  assert.equal(await button("Edit Brand").count(), 0, "a member can edit a mandatory item");
  assert.equal(await button("New organisation theme").count(), 0, "a member sees organisation controls");
});

test("ui_customise_an_admin_sees_the_organisation_controls_and_the_mandatory_switch", async () => {
  await signIn("lea-token");
  await openCustomise("Lea");
  await tab("Theme").click();
  await button("New organisation theme").click();
  await field(page, "Name").fill("Brand");
  await field(page, "Light accent").fill("#D6336C");
  const sw = page.getByRole("switch", { name: "Mandatory", exact: true });
  await sw.waitFor({ state: "visible" });
  await sw.click();
  await button("Save").click();
  await until(() => puts().length === 1, "the save");
  assert.deepEqual(puts()[0].body, { kind: "theme", name: "Brand", scope: "org", mandatory: true, content: { light: { accent: "#D6336C" } } });
  await visible("Required by your organisation");
});

// ---- The dev panel (specs 0097 and 0100)

const devLog = (method, p) => mock.log.filter((r) => r.method === method && (typeof p === "string" ? r.path === p : p.test(r.path)));
const devRequest = (over = {}) => ({
  id: "req-1", person: "person-dan", status: "opened", title: "Wider sidebar", description: "Make the sidebar wider.", route: "/ask", has_screenshot: false,
  reason: null, branch: "dev/wider-sidebar", pull_request_url: "https://github.com/acme/app/pull/12", canary_id: null,
  created_at: "2026-12-04T09:00:00Z", updated_at: "2026-12-04T09:30:00Z", ...over,
});
const openDev = async (pg = page) => {
  await button("Dev panel", pg).click();
  await pg.getByRole("region", { name: "Dev panel" }).waitFor({ state: "visible" });
};
const backIn = async (token) => {
  await field(page, "Dev token").fill(token);
  await page.getByRole("button", { name: "Sign in" }).click();
  await button("New question").waitFor({ state: "visible" });
};

test("ui_dev_the_button_is_absent_without_dev_access_and_nothing_is_asked_of_the_server", async () => {
  await signIn("ann-token");
  await openCustomise();
  assert.equal(await button("Dev panel").count(), 0);
  await page.waitForTimeout(300);
  assert.equal(mock.log.filter((r) => r.path.startsWith("/v1/dev")).length, 0, "a person without dev access asked for dev routes");
  // The key chord of nothing: the panel is not on the page at all.
  assert.equal(await page.getByRole("region", { name: "Dev panel" }).count(), 0);
});

test("ui_dev_filing_a_request_sends_exactly_the_declared_fields_and_says_no_screenshot", async () => {
  await signIn("dan-token", "/vault");
  await visible("Upload files");
  await openDev();
  // Spec 0221: a starting point comes first; its kind goes with the request.
  await button("Change words").click();
  await visible("No screenshot is attached");
  assert.equal(await page.getByRole("switch", { name: "Attach a screenshot (not available)" }).isDisabled(), true);
  await visible("This page: /vault");
  await button("Send request").click();
  await visible("Give the change a title");
  assert.equal(devLog("POST", "/v1/dev/requests").length, 0);
  await field(page, "Title").fill("Bigger buttons");
  await field(page, "What should change").fill("The buttons on Vault are too small.");
  await button("Send request").click();
  await until(() => devLog("POST", "/v1/dev/requests").length === 1, "the request");
  const sent = devLog("POST", "/v1/dev/requests")[0].body;
  assert.deepEqual(sent, { title: "Bigger buttons", description: "The buttons on Vault are too small.", route: "/vault", kind: "words" });
  assert.ok(!("screenshot_png_base64" in sent));
  // Spec 0220: filing only saves it; Build it hands it on, and a server with nothing to build on says so.
  const filed = page.getByRole("group", { name: "Request: Bigger buttons" });
  await filed.waitFor({ state: "visible" });
  await filed.getByRole("button", { name: "Build it: Bigger buttons" }).click();
  await visible("Building is not set up on this server yet");
});

test("ui_dev_my_requests_show_status_and_the_pull_request_and_a_live_one_can_be_cancelled", async () => {
  mock.state.dev.requests.push(devRequest(), devRequest({ id: "req-2", status: "queued", title: "Dark by default", pull_request_url: null, branch: null }));
  await signIn("dan-token");
  await openDev();
  const done = page.getByRole("group", { name: "Request: Wider sidebar" });
  await done.waitFor({ state: "visible" });
  assert.match(await done.innerText(), /Ready to try/);
  assert.equal(await done.getByRole("button", { name: "Open Wider sidebar on GitHub" }).count(), 1);
  const live = page.getByRole("group", { name: "Request: Dark by default" });
  assert.match(await live.innerText(), /Starting soon/);
  await live.getByRole("button", { name: "Cancel request: Dark by default" }).click();
  await until(() => devLog("POST", "/v1/dev/requests/req-2/cancel").length === 1, "the cancel");
  await until(async () => /Cancelled/.test(await live.innerText()), "the status");
});

test("ui_dev_try_this_build_switches_to_the_canary_shows_the_banner_and_goes_back", async () => {
  mock.state.dev.requests.push(devRequest({ canary_id: "can-1" }));
  mock.state.dev.canaryBundles.push("can-1");
  await signIn("dan-token");
  assert.equal(await page.getByRole("group", { name: "Test build in use" }).count(), 0);
  await openDev();
  await page.getByRole("button", { name: "Try it: Wider sidebar" }).click();
  await until(() => devLog("POST", "/v1/dev/canary").length === 1, "the switch");
  assert.deepEqual(devLog("POST", "/v1/dev/canary")[0].body, { canary_id: "can-1" });
  // The page reloaded: sign in again and the banner is the way back.
  await field(page, "Dev token").waitFor({ state: "visible" });
  await backIn("dan-token");
  const banner = page.getByRole("group", { name: "Test build in use" });
  await banner.waitFor({ state: "visible" });
  assert.match(await banner.innerText(), /can-1/);
  // The banner is there on every screen.
  await nav("Vault");
  await banner.waitFor({ state: "visible" });
  await banner.getByRole("button", { name: "Back to normal" }).click();
  await until(() => devLog("DELETE", "/v1/dev/canary").length === 1, "the way back");
  await field(page, "Dev token").waitFor({ state: "visible" });
  await backIn("dan-token");
  assert.equal(await page.getByRole("group", { name: "Test build in use" }).count(), 0);
});

test("ui_dev_a_rate_limit_and_a_failed_hand_over_are_said_plainly", async () => {
  mock.state.dev.rateLimited = true;
  await signIn("dan-token");
  await openDev();
  await button("New idea").click();
  await field(page, "Title").fill("A");
  await field(page, "What should change").fill("B");
  await button("Send request").click();
  await visible("You have filed too many requests this hour");
  mock.state.dev.rateLimited = false;
  mock.state.dev.dispatch = "failed";
  await button("Send request").click();
  assert.equal(devLog("POST", "/v1/dev/requests").length, 2);
  // Spec 0220: the hand over happens at Build it, and its failure is said plainly.
  const filed = page.getByRole("group", { name: "Request: A" });
  await filed.getByRole("button", { name: "Build it: A" }).click();
  await visible("the build could not be started");
});

// ---- Phone width and the keyboard (spec 0101 part d)

const noSideScroll = (pg) => pg.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1 && document.body.scrollWidth <= window.innerWidth + 1);

test("ui_customise_and_dev_panel_fit_a_phone_and_work_from_the_keyboard", async () => {
  mock.seedItem({ kind: "theme", name: "Rose", scope: "personal", author: "person-dan", content: { light: { accent: "#D6336C" } } });
  mock.state.dev.requests.push(devRequest());
  const phone = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true });
  const pg = await phone.newPage();
  pg.setDefaultTimeout(LONG);
  try {
    await signIn("dan-token", "/settings/customise", pg);
    await pg.getByText("In effect now").first().waitFor({ state: "visible" });
    assert.equal(await noSideScroll(pg), true, "Customise scrolls sideways");
    await tab("Theme", pg).click();
    await button("Edit Rose", pg).click();
    await editor(pg).waitFor({ state: "visible" });
    for (const b of ["Save", "Close"]) {
      const r = await button(b, pg).boundingBox();
      assert.ok(r.x >= 0 && r.x + r.width <= 390, `${b} is off screen: ${JSON.stringify(r)}`);
      assert.ok(r.height >= 28, `${b} is too small to press`);
    }
    // Everything has a name: no unlabelled control.
    const unnamed = await pg.evaluate(() => [...document.querySelectorAll("input,textarea,button,[role=switch],[role=tab]")].filter((e) => !(e.getAttribute("aria-label") || e.textContent?.trim() || e.getAttribute("title"))).length);
    assert.equal(unnamed, 0);
    // The dev panel from the top bar.
    await button("Dev panel", pg).click();
    await pg.getByRole("region", { name: "Dev panel" }).waitFor({ state: "visible" });
    await until(async () => (await pg.getByRole("region", { name: "Dev panel" }).boundingBox()).x < 0.5, "the panel to finish sliding in");
    const reg = await pg.getByRole("region", { name: "Dev panel" }).boundingBox();
    assert.ok(reg.x >= 0 && reg.x + reg.width <= 390 + 1, `the panel is wider than the screen: ${JSON.stringify(reg)}`);
    assert.equal(await noSideScroll(pg), true, "the dev panel scrolls sideways");
  } finally {
    await phone.close();
  }
  // The keyboard alone: the arrows reach the kind tabs, Enter presses the focused one.
  await signIn("ann-token", "/settings/customise");
  await visible("In effect now");
  await tab("Settings").focus();
  await page.keyboard.press("ArrowRight"); // the segmented control moves between its tabs with the arrows
  assert.equal(await page.evaluate(() => document.activeElement?.getAttribute("aria-label")), "Keys");
  await page.keyboard.press("Enter");
  await page.getByRole("list", { name: "Keys in effect" }).waitFor({ state: "visible" });
});

test("ui_customise_and_dev_panel_screenshots", async () => {
  mock.seedItem({ kind: "theme", name: "Rose", scope: "personal", author: "person-dan", content: { light: { accent: "#D6336C" }, dark: { accent: "#F06595" } } });
  mock.seedItem({ kind: "theme", name: "Brand", scope: "org", author: "person-lea", mandatory: true, content: { light: { "accent-soft": "#FCE4EC" } } });
  mock.seedItem({ kind: "settings", name: "Team quiet", scope: "team:team-sales", author: "person-ann", content: { density: "compact" } });
  mock.seedItem({ kind: "layout", name: "Wide", scope: "personal", author: "person-dan", content: { root: { id: "main", direction: "row", children: [{ id: "sidebar", size: 260 }] } } });
  mock.state.dev.requests.push(devRequest({ canary_id: "can-1" }), devRequest({ id: "req-2", status: "queued", title: "Dark by default", pull_request_url: null, branch: null }));
  mock.state.dev.canaryBundles.push("can-1");
  const shot = (name, pg) => pg.screenshot({ path: path.join(shotDir, name) });
  const modes = [
    ["light", { viewport: { width: 1440, height: 900 }, colorScheme: "light" }],
    ["dark", { viewport: { width: 1440, height: 900 }, colorScheme: "dark" }],
    ["phone", { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, colorScheme: "light" }],
  ];
  for (const [name, opts] of modes) {
    const c = await browser.newContext({ ...opts, deviceScaleFactor: 2 });
    const pg = await c.newPage();
    pg.setDefaultTimeout(LONG);
    try {
      await signIn("dan-token", "/settings/customise", pg);
      await pg.getByText("In effect now").first().waitFor({ state: "visible" });
      await shot(`customise-${name}.png`, pg);
      await tab("Theme", pg).click();
      await button("Edit Rose", pg).click();
      await editor(pg).waitFor({ state: "visible" });
      await shot(`customise-theme-editor-${name}.png`, pg);
      await tab("Layout", pg).click();
      await button("Edit Wide", pg).click();
      await field(pg, "Layout JSON").waitFor({ state: "visible" });
      await shot(`customise-layout-editor-${name}.png`, pg);
      await openDev(pg);
      await pg.getByRole("group", { name: "Request: Wider sidebar" }).waitFor({ state: "visible" });
      await until(async () => (await pg.getByRole("region", { name: "Dev panel" }).boundingBox()).x + 1 >= 0 && (await pg.getByRole("region", { name: "Dev panel" }).boundingBox()).x + (await pg.getByRole("region", { name: "Dev panel" }).boundingBox()).width <= (opts.viewport.width + 1) , "the panel to settle");
      await pg.waitForTimeout(300);
      await shot(`dev-panel-${name}.png`, pg);
    } finally {
      await c.close();
    }
  }
  // The banner of a canary build, on the same pages.
  mock.state.dev.canary = "can-1";
  await signIn("dan-token", "/ask");
  await page.getByRole("group", { name: "Test build in use" }).waitFor({ state: "visible" });
  await shot("canary-banner.png", page);
});

// ---------------------------------------------------------------------------------------
// Spec 0191: the Glass theme.

/** WCAG contrast of the theme's text over the glass at the lightest and darkest points of the wash, both modes. */
test("ui_glass_text_on_glass_is_at_least_4_5_to_1_over_the_wash_in_both_modes", async () => {
  const theme = JSON.parse(fs.readFileSync(path.join(here, "..", "theme.json"), "utf8")).cssVars;
  const hex = (h) => {
    const s = h.replace("#", "");
    const n = (i) => parseInt(s.slice(i, i + 2), 16);
    return { r: n(0), g: n(2), b: n(4), a: s.length >= 8 ? n(6) / 255 : 1 };
  };
  const over = (f, b, k = 1) => {
    const a = f.a * k;
    return { r: f.r * a + b.r * (1 - a), g: f.g * a + b.g * (1 - a), b: f.b * a + b.b * (1 - a), a: 1 };
  };
  const lum = (c) => {
    const [r, g, b] = [c.r, c.g, c.b].map((v) => { const x = v / 255; return x <= 0.03928 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4; });
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  const ratio = (a, b) => { const x = lum(a), y = lum(b); return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05); };
  const worst = [];
  for (const mode of ["light", "dark"]) {
    const v = theme[mode];
    const c = (k) => hex(v[k]);
    // The backdrop: the page colour alone (one end), each pool of the wash at its centre, and all three stacked (the other end).
    const w1 = over(c("wash-1"), c("bg")), w2 = over(c("wash-2"), c("bg")), w3 = over(c("wash-3"), c("bg"));
    const all = over(c("wash-3"), over(c("wash-2"), w1));
    for (const [where, back] of Object.entries({ plain: c("bg"), w1, w2, w3, all })) {
      for (const kind of ["glass", "glass-strong"]) {
        const surface = over(c(kind), back);
        // The selected row's fill (accent at 15%) sits on the glass too.
        const selected = over(c("accent"), surface, 0.15);
        for (const [what, fg, on] of [["text", c("text"), surface], ["text-2", c("text-2"), surface], ["accent", c("accent"), surface], ["text on a selected fill", c("text"), selected]]) {
          const r = ratio(fg, on);
          worst.push([r, `${mode} ${where} ${kind}: ${what} ${r.toFixed(2)}`]);
        }
      }
    }
    worst.push([ratio(c("on-accent"), c("accent")), `${mode}: on-on-accent over accent ${ratio(c("on-accent"), c("accent")).toFixed(2)}`]);
  }
  const bad = worst.filter(([r]) => r < 4.5).map(([, s]) => s);
  assert.deepEqual(bad, [], `below 4.5:1: ${bad.join("; ")}`);
});

test("ui_palette_opens_with_ctrl_k_jumps_searches_files_and_threads_and_starts_an_ask", async () => {
  await signIn("ann-token");
  await visible("What would you like to know, Ann?");
  const input = () => page.getByPlaceholder("Search screens, files and conversations, or ask");
  const row = (name) => page.getByRole("option", { name }).first();
  // From the keyboard, and from the sidebar's search field.
  await press("Control+k");
  await input().waitFor({ state: "visible" });
  await press("Escape");
  await input().waitFor({ state: "hidden" });
  await button("Command palette").first().click();
  await input().waitFor({ state: "visible" });
  // Anything that is not a name is a question: the first row asks it.
  mock.releaseAsk();
  await input().fill(Q.default);
  await row(new RegExp(`^Ask: ${Q.default.slice(0, 12)}`)).click();
  await input().waitFor({ state: "hidden" });
  await page.getByText("Northwind has 42 active customers").first().waitFor({ state: "visible" });
  // Jump to a screen.
  await press("Control+k");
  await input().fill("ledg");
  await row("Ledger").click();
  await input().waitFor({ state: "hidden" });
  await page.waitForURL(/\/ledger/);
  // Files by name (the server's search, after a pause) and conversations by title.
  await press("Control+k");
  await input().fill("pricing");
  await row("Draft pricing.csv").waitFor({ state: "visible" });
  await row("Meridian renewal pricing").click();
  await page.waitForURL(/\/t\//);
});

test("ui_look_iron_rain_is_the_default_glass_and_classic_are_selectable_and_less_transparency_makes_the_material_opaque", async () => {
  await signIn("ann-token");
  const side = () => page.locator('[aria-label="Main"]').first().locator("xpath=..");
  const bgOf = (loc) => loc.evaluate((el) => getComputedStyle(el).backgroundColor);
  const blur = (loc) => loc.evaluate((el) => getComputedStyle(el).backdropFilter);
  // Iron Rain (spec 0210): the warm paper page, the deeper gold fill of the primary button in light (#9C7A14, so its edge is 3:1), and the glass structure kept:
  // a translucent fill and a backdrop filter on the sidebar.
  await until(async () => (await pageColour()) === IRON_RAIN_BG.light, "the Iron Rain page colour");
  await until(async () => (await css(button("New question"), "backgroundColor")) === "rgb(156, 122, 20)", "the gold button");
  assert.equal(await css(button("New question").getByText("New question", { exact: true }), "color"), "rgb(19, 14, 0)", "text on the gold");
  const ironBg = await bgOf(side());
  assert.match(ironBg, /rgba\(241, 237, 230,/, `the Iron Rain glass is not the card colour, translucent: ${ironBg}`);
  assert.match(await blur(side()), /blur/);
  await openCustomise();
  assert.equal(await tab("Iron Rain").getAttribute("aria-selected"), "true", "Iron Rain is the chosen look");
  // Less transparency: the same bar, opaque, no blur.
  await page.getByRole("switch", { name: "Less transparency" }).click();
  await until(async () => !/rgba\(/.test(await bgOf(side())), "the material to turn opaque");
  assert.ok(!/blur/.test(await blur(side())), "blur stays on with less transparency");
  await page.getByRole("switch", { name: "Less transparency" }).click();
  // Glass (spec 0191): its own page colour and blue accent, still translucent.
  await tab("Glass").click();
  await until(async () => (await pageColour()) === GLASS_BG.light, "the Glass page colour");
  await until(async () => (await css(button("New question"), "backgroundColor")) === "rgb(0, 98, 224)", "the blue button");
  await until(async () => /rgba\(/.test(await bgOf(side())), "glass to stay translucent");
  // Classic: the flat theme of spec 0031, flat sidebar and small radii.
  await tab("Classic").click();
  await until(async () => (await bgOf(page.locator("body"))) !== "" , "classic");
  await until(async () => !/rgba\(/.test(await bgOf(side())), "the classic sidebar to be flat");
  await tab("Iron Rain").click();
  await until(async () => /rgba\(/.test(await bgOf(side())), "glass to come back");
  await until(async () => (await pageColour()) === IRON_RAIN_BG.light, "Iron Rain to come back");
  // The choice is kept on this device: a reload with Glass chosen opens in Glass.
  await tab("Glass").click();
  await until(async () => (await pageColour()) === GLASS_BG.light, "Glass again");
  await signIn("ann-token");
  await until(async () => (await pageColour()) === GLASS_BG.light, "Glass after a reload");
});

test("ui_a_saved_change_is_confirmed_by_a_toast_not_an_inline_notice", async () => {
  await signIn("ann-token");
  await openCustomise();
  await tab("Theme").click();
  await button("New theme").click();
  await field(page, "Name").fill("Toasty");
  await field(page, "Light accent").fill("#D6336C");
  await button("Save").click();
  await page.getByText(/Saved/).first().waitFor({ state: "visible" });
});

/** Every main screen in the Glass theme, light and dark, at a desktop and a phone width, at 2x: docs/glass-*.png.
 * Glass is no longer the default (spec 0210), so each context chooses it first, and the page colour proves it. */
test("ui_glass_screenshots", async () => {
  const screens = [
    ["ask", "ann-token", "/", "What would you like to know, Ann?"],
    ["thread", "ann-token", "/t/t-contoso", "Contoso has been a customer"],
    ["vault", "ann-token", "/vault", "Upload files"],
    ["conflicts", "ann-token", "/conflicts", null],
    ["interviews", "ann-token", "/interview", null],
    ["questions", "ann-token", "/questions", "Open questions"],
    ["ontology", "lea-token", "/ontology", "Customer"],
    ["ledger", "lea-token", "/ledger", "Changes, last 14 days"],
    ["memory", "ann-token", "/memory", null],
    ["customise", "ann-token", "/settings/customise", "In effect now"],
    ["models", "lea-token", "/settings/models", "Current model"],
  ];
  const sizes = [["desktop", { width: 1280, height: 800 }], ["phone", { width: 390, height: 844 }]];
  for (const [device, viewport] of sizes) {
    for (const scheme of ["light", "dark"]) {
      const ctx = await browser.newContext({ viewport, deviceScaleFactor: 2, colorScheme: scheme, isMobile: device === "phone", hasTouch: device === "phone" });
      await useLook(ctx, "glass");
      const pg = await ctx.newPage();
      pg.setDefaultTimeout(LONG);
      await pg.goto(mock.url + "/");
      await field(pg, "Dev token").waitFor({ state: "visible" });
      await until(async () => (await pageColour(pg)) === GLASS_BG[scheme], `the Glass page colour (${scheme})`);
      await pg.waitForTimeout(700);
      await pg.screenshot({ path: path.join(shotDir, `glass-signin-${scheme}-${device}.png`) });
      for (const [name, token, route, text] of screens) {
        await signIn(token, route, pg);
        if (text) await pg.getByText(text).first().waitFor({ state: "visible" });
        else await pg.waitForTimeout(1200);
        await pg.waitForTimeout(700);
        await pg.screenshot({ path: path.join(shotDir, `glass-${name}-${scheme}-${device}.png`) });
        await assertNoOverflow(pg, `${name}, ${scheme}, ${device}`);
      }
      await ctx.close();
    }
  }
});

test("ui_glass_vault_twopane_screenshots", async () => {
  const sizes = [["desktop", { width: 1280, height: 800 }], ["phone", { width: 390, height: 844 }]];
  for (const [device, viewport] of sizes) {
    for (const scheme of ["light", "dark"]) {
      const ctx = await browser.newContext({ viewport, deviceScaleFactor: 2, colorScheme: scheme, isMobile: device === "phone", hasTouch: device === "phone" });
      await useLook(ctx, "glass");
      const pg = await ctx.newPage();
      pg.setDefaultTimeout(LONG);
      // A content search with the file open beside it; on a phone the search with the file as a sheet is the second picture.
      await signIn("ann-token", "/vault/f-policy?q=delivery", pg);
      await pg.getByText("Who can see it").first().waitFor({ state: "visible" });
      await until(async () => (await pageColour(pg)) === GLASS_BG[scheme], `the Glass page colour (${scheme})`);
      await pg.waitForTimeout(900);
      await pg.screenshot({ path: path.join(shotDir, `glass-vault-twopane-${scheme}-${device}.png`) });
      if (device === "phone") {
        await pg.getByRole("button", { name: "Close file", exact: true }).click();
        await pg.getByRole("region", { name: "File" }).waitFor({ state: "hidden" });
        await pg.waitForTimeout(900);
        await pg.screenshot({ path: path.join(shotDir, `glass-vault-twopane-list-${scheme}-${device}.png`) });
      }
      await ctx.close();
    }
  }
});

// ---------------------------------------------------------------------------------------
// Spec 0210: the Iron Rain colours as the default look.

/**
 * Ask (empty and with an answer that has the orange-red "People disagree" callout beside gold), the Vault, Conflicts,
 * a chart document (the series palette), the sign-in screen and Settings (Customise, where the look is chosen), in the
 * Iron Rain look with no choice stored, light and dark, at a desktop and a phone width, at 2x: docs/iron-rain-*.png.
 * Every screen is also run through the overflow check of spec 0203, and the browser's bar colour (`theme-color`,
 * written by host.js from the app's drawing) is the look's page colour.
 */
test("ui_iron_rain_screenshots", async () => {
  const chart = JSON.stringify({ ...BLOCKS.chart, cite: undefined });
  const doc = mock.addDoc({ name: "Revenue.chart.json", kind: "chart", versions: [chart] });
  const screens = [
    ["ask", "ann-token", "/", "What would you like to know, Ann?"],
    ["vault", "ann-token", "/vault", "Upload files"],
    ["conflicts", "ann-token", "/conflicts", null],
    ["document", "ann-token", `/vault/${doc}`, null],
    ["settings", "ann-token", "/settings/customise", "In effect now"],
  ];
  const sizes = [["desktop", { width: 1280, height: 800 }], ["phone", { width: 390, height: 844 }]];
  for (const [device, viewport] of sizes) {
    for (const scheme of ["light", "dark"]) {
      const ctx = await browser.newContext({ viewport, deviceScaleFactor: 2, colorScheme: scheme, isMobile: device === "phone", hasTouch: device === "phone" });
      const pg = await ctx.newPage();
      pg.setDefaultTimeout(LONG);
      const where = (name) => `iron rain ${name}, ${scheme}, ${device}`;
      await pg.goto(mock.url + "/");
      await field(pg, "Dev token").waitFor({ state: "visible" });
      // The sign-in screen is drawn in the look too (the theme is applied before anyone signs in).
      await until(async () => (await pageColour(pg)) === IRON_RAIN_BG[scheme], `the Iron Rain page colour on sign-in (${scheme})`);
      await pg.waitForTimeout(700);
      await pg.screenshot({ path: path.join(shotDir, `iron-rain-signin-${scheme}-${device}.png`) });
      await assertNoOverflow(pg, where("sign-in"));
      for (const [name, token, route, ready] of screens) {
        await signIn(token, route, pg);
        if (name === "document") await pg.locator('[aria-label="Chart preview"]').first().waitFor({ state: "visible" });
        else if (ready) await pg.getByText(ready).first().waitFor({ state: "visible" });
        else await pg.waitForTimeout(1200);
        await pg.waitForTimeout(700);
        assert.equal(await pageColour(pg), IRON_RAIN_BG[scheme], `${where(name)}: not the Iron Rain page`);
        await pg.screenshot({ path: path.join(shotDir, `iron-rain-${name}-${scheme}-${device}.png`) });
        await assertNoOverflow(pg, where(name));
      }
      // An answer with a disagreement: the warning's orange-red callout and scales icon next to the gold citations.
      await signIn("ann-token", "/", pg);
      mock.releaseAsk();
      await ask(Q.payment, pg);
      await pg.getByText("People disagree about this").first().waitFor({ state: "visible" });
      await pg.waitForTimeout(700);
      await pg.screenshot({ path: path.join(shotDir, `iron-rain-answer-${scheme}-${device}.png`) });
      await assertNoOverflow(pg, where("answer with a disagreement"));
      // The browser's bar colour follows the look: near the page colour (a faint gold glow at most), never white or black.
      const theme = await pg.evaluate(() => [...document.querySelectorAll('meta[name="theme-color"]')].map((m) => m.content));
      assert.equal(theme.length, 1, "one theme-color");
      const [r, g, b] = theme[0].match(/\d+/g).map(Number);
      const [pr, pgr, pb] = IRON_RAIN_BG[scheme].match(/\d+/g).map(Number);
      assert.ok(Math.max(Math.abs(r - pr), Math.abs(g - pgr), Math.abs(b - pb)) <= 12, `theme-color ${theme[0]} is not the Iron Rain page ${IRON_RAIN_BG[scheme]}`);
      await ctx.close();
    }
  }
});

test("ui_a_sign_in_refused_because_the_person_was_erased_says_so", async () => {
  await signedOut({ oidc: true, devTokens: false, refuse: "person_erased" });
  const tab = await providerSignIn();
  await tab.getByText("This account was erased. Ask an administrator.").first().waitFor({ state: "visible" });
});

// ---------------------------------------------------------------------------------------
// Phone polish (spec 0197): the floating tab bar, the page under it, and text that stays in its box.
// Emulated with Chromium and the iPhone 14 descriptor (touch, mobile, coarse pointer); the window height
// stands for Safari's toolbar states: 844 is the toolbar collapsed, 664 expanded (the descriptor's own).
// What Chromium cannot do is draw Safari's floating toolbar itself, so "the strip under the toolbar"
// is made by shortening the app's box and looking at what the page paints below it.

async function phone(width, height, scheme = "light") {
  const c = await browser.newContext({ ...devices["iPhone 14"], viewport: { width, height }, screen: { width, height }, deviceScaleFactor: 1, colorScheme: scheme });
  const pg = await c.newPage();
  pg.setDefaultTimeout(LONG);
  return { c, pg };
}
const tabBar = (pg) => pg.getByRole("navigation", { name: "Tabs" });
const near = (a, b, tol, what) => assert.ok(Math.abs(a - b) <= tol, `${what}: ${a} vs ${b} (tolerance ${tol})`);

/** Reads pixels of a PNG (a screenshot) through a canvas in another page of the same browser. */
async function pixelsOf(png, points) {
  const c = await browser.newContext();
  const pg = await c.newPage();
  try {
    return await pg.evaluate(async ([b64, pts]) => {
      const img = new Image();
      img.src = `data:image/png;base64,${b64}`;
      await img.decode();
      const cv = document.createElement("canvas");
      cv.width = img.width;
      cv.height = img.height;
      const g = cv.getContext("2d");
      g.drawImage(img, 0, 0);
      return pts.map(([x, y]) => [...g.getImageData(x, y, 1, 1).data].slice(0, 3));
    }, [png.toString("base64"), points]);
  } finally {
    await c.close();
  }
}
const maxDiff = (a, b) => Math.max(...a.map((v, i) => Math.abs(v - b[i])));

test("ui_phone_tab_bar_floats_with_equal_cells_gaps_and_insets", async () => {
  for (const [w, h] of [[320, 664], [320, 844], [390, 664], [390, 844], [430, 760], [430, 932]]) {
    const { c, pg } = await phone(w, h);
    try {
      await signIn("ann-token", "/", pg);
      await tabBar(pg).waitFor({ state: "visible" });
      await pg.waitForTimeout(500);
      const where = `${w}x${h}`;
      const bar = await tabBar(pg).boundingBox();
      const cells = await Promise.all((await tabBar(pg).getByRole("button").all()).map((b) => b.boundingBox()));
      assert.equal(cells.length, 5, `${where}: five cells`);
      // Floating: the same gap left, right and bottom.
      near(bar.x, 12, 1, `${where} left gap`);
      near(w - (bar.x + bar.width), 12, 1, `${where} right gap`);
      near(h - (bar.y + bar.height), 12, 1, `${where} bottom gap`);
      // Equal cells, and the selected fill (a cell) inset the same on every side of the bar.
      for (const q of cells) near(q.width, cells[0].width, 1.1, `${where} cell width`);
      const top = cells[0].y - bar.y;
      near(bar.y + bar.height - (cells[0].y + cells[0].height), top, 1, `${where} bottom inset`);
      near(cells[0].x - bar.x, top, 1, `${where} left inset`);
      const last = cells[4];
      near(bar.x + bar.width - (last.x + last.width), top, 1, `${where} right inset`);
      for (let i = 1; i < 5; i++) near(cells[i].x, cells[i - 1].x + cells[i - 1].width, 1.5, `${where} cells touch`);
      // Each label sits inside its own cell, one line, centred, and never touches its neighbour's.
      const labels = [];
      for (const [i, name] of ["Ask", "Vault", "Conflicts", "Interviews", "More"].entries()) {
        const t = await tabBar(pg).getByRole("button").nth(i).getByText(name, { exact: true }).boundingBox();
        assert.ok(t.x >= cells[i].x - 0.5 && t.x + t.width <= cells[i].x + cells[i].width + 0.5, `${where}: "${name}" inside its cell ${JSON.stringify([t, cells[i]])}`);
        assert.ok(t.height < 22, `${where}: "${name}" is one line (${t.height})`);
        near(t.x + t.width / 2, cells[i].x + cells[i].width / 2, 1.5, `${where} "${name}" centred`);
        labels.push(t);
      }
      for (let i = 1; i < 5; i++) assert.ok(labels[i].x - (labels[i - 1].x + labels[i - 1].width) >= 3, `${where}: "${i}" touches the label before it`);
      // Icon and label are centred vertically in the cell: the same space above and below.
      const icon = await tabBar(pg).getByRole("button").nth(1).locator(".nsh-v").first().boundingBox();
      const topSpace = icon.y - cells[1].y;
      const bottomSpace = cells[1].y + cells[1].height - (labels[1].y + labels[1].height);
      near(topSpace, bottomSpace, 4, `${where}: space above the icon and below the label`);
      // The corner radius is half the bar's height.
      const radius = await tabBar(pg).evaluate((el) => parseFloat(getComputedStyle(el).borderTopLeftRadius));
      near(radius, bar.height / 2, 1, `${where} corner radius`);
      // The selected cell is the same size as the others (the fill is the cell).
      near(cells[0].height, cells[1].height, 1.1, `${where} cell height`);
    } finally {
      await c.close();
    }
  }
});

test("ui_phone_tab_bar_badge_beside_its_icon_and_99_plus_fits", async () => {
  const { c, pg } = await phone(320, 664);
  try {
    await signIn("ann-token", "/", pg);
    await tabBar(pg).waitFor({ state: "visible" });
    const cell = tabBar(pg).getByRole("button", { name: "Conflicts", exact: true });
    const badge = async () => cell.getByLabel(/open$/).boundingBox();
    const icon = await cell.locator(".nsh-v").first().boundingBox();
    const one = await badge();
    assert.ok(one.x >= icon.x + icon.width - 2, `the badge is right of the icon: ${JSON.stringify([one, icon])}`);
    assert.ok(one.y <= icon.y, "the badge is at the icon's top");
    // 150 open conflicts: "99+", inside the bar.
    mock.state.conflicts = Array.from({ length: 150 }, (_, i) => ({
      id: `c-${i}`, status: "open", owner: null, summary: `Disagreement ${i}`, opened_at: "2026-11-30T09:00:00Z",
      claims: [{ id: `a-${i}`, statement: "A", kind: "fact", probability: 0.5 }, { id: `b-${i}`, statement: "B", kind: "fact", probability: 0.5 }],
    }));
    await pg.reload();
    await field(pg, "Dev token").fill("ann-token");
    await pg.getByRole("button", { name: "Sign in" }).click();
    await cell.getByText("99+", { exact: true }).waitFor({ state: "visible" });
    const big = await badge();
    const bar = await tabBar(pg).boundingBox();
    assert.ok(big.x + big.width <= bar.x + bar.width - 4, `99+ fits inside the bar: ${JSON.stringify([big, bar])}`);
    const next = await tabBar(pg).getByRole("button", { name: "Interviews", exact: true }).getByText("Interviews", { exact: true }).boundingBox();
    assert.ok(big.y + big.height < next.y, "the badge is above the next label, not on it");
  } finally {
    await c.close();
  }
});

for (const scheme of ["light", "dark"]) {
  test(`ui_phone_page_runs_under_the_bar_to_the_bottom_edge_${scheme}`, async () => {
    const { c, pg } = await phone(390, 664, scheme);
    try {
      // (the empty Ask screen: nothing near the bottom edge to blur into the strip being measured)
      await signIn("ann-token", "/", pg);
      await tabBar(pg).waitFor({ state: "visible" });
      await pg.waitForTimeout(1500);
      const sample = async (h, extra = []) => pixelsOf(await pg.screenshot(), [[3, h - 1], [3, h - 45], [387, h - 1], [387, h - 45], ...extra]);
      // Below the bar the wash goes on to the page's edge: no flat band of another colour.
      let [b1, a1, b2, a2] = await sample(664);
      assert.ok(maxDiff(b1, a1) <= 12, `the bottom row ${b1} differs from 45px above it ${a1}`);
      assert.ok(maxDiff(b2, a2) <= 12, `the bottom row (right) ${b2} differs from 45px above it ${a2}`);
      // The app's box is the dynamic viewport, and follows a resize: Safari's toolbar going away.
      for (const h of [844, 760, 664]) {
        await pg.setViewportSize({ width: 390, height: h });
        await pg.waitForTimeout(700);
        const box = await pg.evaluate(() => JSON.parse(JSON.stringify(document.getElementById("app").getBoundingClientRect())));
        near(box.height, h, 1, `the app is ${h} tall after the resize`);
        const bar = await tabBar(pg).boundingBox();
        near(h - (bar.y + bar.height), 12, 1, `the bar keeps its gap at ${h}`);
        [b1, a1] = await sample(h);
        assert.ok(maxDiff(b1, a1) <= 12, `${h}: the bottom row ${b1} differs from 45px above it ${a1}`);
      }
      // What the app's box does not cover (Safari draws the page's own background beside its toolbar) is the wash's colour:
      // shorten the box by 70 and look at the strip.
      await pg.evaluate(() => { document.getElementById("app").style.height = "calc(100dvh - 70px)"; });
      await pg.waitForTimeout(800);
      // (the bar and its shadow are hidden: only the page is compared)
      await tabBar(pg).evaluate((el) => { el.parentElement.style.visibility = "hidden"; });
      await pg.waitForTimeout(200);
      const px = await sample(664, [[3, 664 - 70 - 3], [387, 664 - 70 - 3]]);
      const [strip, stripRight, edge, edgeRight] = [px[0], px[2], px[4], px[5]];
      const flat = scheme === "light" ? [255, 255, 255] : [0, 0, 0];
      // (the dark page colour itself is #09090A in Iron Rain, the default look (#08080C in Glass), about 10 from black at its
      // quietest corner, and the light one #FAFAF7, 8 from white, so the bar is a little lower there)
      assert.ok(maxDiff(strip, flat) > (scheme === "light" ? 12 : 6) || maxDiff(stripRight, flat) > 6, `the strip is not plain ${flat}: ${strip}`);
      assert.ok(maxDiff(strip, edge) <= 14, `the strip ${strip} does not match the wash at the app's edge ${edge}`);
      assert.ok(maxDiff(stripRight, edgeRight) <= 14, `the strip's right ${stripRight} does not match the wash at the app's edge ${edgeRight}`);
      // The browser's bar colour is the wash's top edge, not white or black.
      const theme = await pg.evaluate(() => [...document.querySelectorAll('meta[name="theme-color"]')].map((m) => m.content));
      assert.equal(theme.length, 1, "one theme-color");
      assert.notEqual(theme[0], "rgb(255,255,255)");
      assert.notEqual(theme[0], "rgb(0,0,0)");
    } finally {
      await c.close();
    }
  });
}

// An open sheet reaches the screen's edges on a phone: the strips beyond the app's box (Safari's toolbar at the bottom, the
// status bar at the top) carry on in the sheet's colour, not the page's (the owner's iPhone screenshot of the dev panel,
// 2026-12-13). The strip is made by shortening the app's box by 70, as in the test above.
const SHEET_SHOTS = process.env.SHEET_SHOTS;
for (const scheme of ["light", "dark"]) {
  test(`ui_phone_open_sheet_reaches_under_safaris_bars_${scheme}`, async () => {
    const h = 664;
    const strip = async (pg) => {
      const [left, right, inside] = await pixelsOf(await pg.screenshot(), [[8, h - 8], [382, h - 8], [8, h - 70 - 2]]);
      return { left, right, inside };
    };
    const shot = async (pg, name) => {
      if (SHEET_SHOTS) await pg.screenshot({ path: `${SHEET_SHOTS}/${name}-${scheme}.png` });
    };
    // The dev panel: a side sheet the full width of a phone.
    {
      const { c, pg } = await phone(390, h, scheme);
      try {
        await signIn("dan-token", "/ask", pg);
        await button("Dev panel", pg).waitFor({ state: "visible" });
        await pg.waitForTimeout(1200);
        await pg.evaluate(() => { document.getElementById("app").style.height = "calc(100dvh - 70px)"; });
        await pg.waitForTimeout(600);
        const closed = await strip(pg);
        await button("Dev panel", pg).click();
        const panel = pg.getByRole("region", { name: "Dev panel" });
        await panel.waitFor({ state: "visible" });
        await until(async () => (await panel.boundingBox()).x < 0.5, "the panel to finish sliding in");
        await pg.waitForTimeout(900);
        await shot(pg, "dev-panel");
        const open = await strip(pg);
        const surface = await panel.evaluate((el) => getComputedStyle(el).backgroundColor);
        assert.ok(maxDiff(open.left, open.inside) <= 6, `under the toolbar ${open.left} is not the panel's ${open.inside} (${surface})`);
        assert.ok(maxDiff(open.right, open.inside) <= 6, `under the toolbar (right) ${open.right} is not the panel's ${open.inside}`);
        // The browser's bar colour (Safari's status bar) is the panel's too.
        const theme = await pg.evaluate(() => document.querySelector('meta[name="theme-color"]')?.content);
        const rgb = theme.match(/\d+/g).map(Number);
        assert.ok(maxDiff(rgb, open.inside) <= 6, `the browser's bar colour ${theme} is not the panel's ${open.inside}`);
        // Closed again, the strips go back to the page's colour.
        await pg.keyboard.press("Escape");
        await until(async () => (await panel.count()) === 0 || !(await panel.isVisible()), "the panel to close");
        await pg.waitForTimeout(1200);
        const again = await strip(pg);
        assert.ok(maxDiff(again.left, closed.left) <= 6, `after closing, ${again.left} is not the page's ${closed.left}`);
      } finally {
        await c.close();
      }
    }
    // A Vault file: a bottom sheet that reaches the bottom edge (the top keeps the dimmed page above the sheet).
    {
      const { c, pg } = await phone(390, h, scheme);
      try {
        await signIn("ann-token", "/vault/f-draft", pg);
        await button("Close file", pg).waitFor({ state: "visible" });
        await pg.waitForTimeout(1500);
        await pg.evaluate(() => { document.getElementById("app").style.height = "calc(100dvh - 70px)"; });
        await pg.waitForTimeout(900);
        await shot(pg, "vault-file");
        const open = await strip(pg);
        assert.ok(maxDiff(open.left, open.inside) <= 8, `under the toolbar ${open.left} is not the sheet's ${open.inside}`);
        assert.ok(maxDiff(open.right, open.inside) <= 8, `under the toolbar (right) ${open.right} is not the sheet's ${open.inside}`);
      } finally {
        await c.close();
      }
    }
  });
}

// Every screen, sheet, dialog and state on a phone meets the strip beyond the app's box without a line, at the bottom
// (what Safari draws under its floating toolbar) and the top (under the status bar): the owner's iPhone screenshots,
// 2026-12-13, and his "check ALL places". The strips are made by moving the app's box 50 down and making it 120 shorter,
// so 50 of page shows above it and 70 below. A screen's edge rows must match the strips at every point across. A sheet's
// own content may scroll to its edge (as content scrolls under Safari's toolbar on any page), so for a sheet the points
// are its side margins, where only its surface (or the dimmed page beside it) is drawn.
const EDGE_SHOTS = process.env.EDGE_SHOTS;
const EDGE_STATES = [
  // [name, token (null: signed out), path, what to do once there, "screen" | "sheet"]
  ["sign-in", null, "/", null, "screen"],
  ["ask", "ann-token", "/", null, "screen"],
  ["ask-answer", "ann-token", "/", async (pg) => { mock.releaseAsk(); await ask(Q.default, pg); await pg.getByText("Northwind has 42 active customers").first().waitFor({ state: "visible" }); }, "screen"],
  ["ask-save-offer", "ann-token", "/", async (pg) => { mock.releaseAsk(); await ask(Q.statement, pg); await pg.getByText("Save this to company knowledge?").first().waitFor({ state: "visible" }); }, "screen"],
  ["ask-typing", "ann-token", "/", async (pg) => { await composer(pg).fill("Where is the returns policy?"); }, "screen"],
  ["conversation", "ann-token", "/t/t-contoso", async (pg) => { await pg.getByText("Shared with 2 people").first().waitFor({ state: "visible" }); }, "screen"],
  ["vault", "ann-token", "/vault", null, "screen"],
  ["vault-empty-search", "ann-token", "/vault?q=zzzz-nothing", null, "screen"],
  ["conflicts", "ann-token", "/conflicts", null, "screen"],
  ["interviews", "ann-token", "/interview", null, "screen"],
  ["questions", "ann-token", "/questions", null, "screen"],
  ["ontology", "ann-token", "/ontology", null, "screen"],
  ["ledger", "ann-token", "/ledger", null, "screen"],
  ["memory", "ann-token", "/memory", null, "screen"],
  ["settings-models", "ann-token", "/settings/models", null, "screen"],
  ["settings-customise", "ann-token", "/settings/customise", null, "screen"],
  ["settings-members", "ann-token", "/settings/members", null, "screen"],
  ["more-sheet", "ann-token", "/", async (pg) => { await button("More", pg).click(); }, "sheet"],
  ["vault-file-sheet", "ann-token", "/vault/f-draft", async (pg) => { await button("Close file", pg).waitFor({ state: "visible" }); }, "sheet"],
  ["document-panel", "ann-token", "/ask?doc=f-policy", null, "sheet"],
  ["share-sheet", "ann-token", "/t/t-contoso", async (pg) => { await button("Share", pg).click(); await pg.getByText("Share this conversation").first().waitFor({ state: "visible" }); }, "sheet"],
  ["evidence", "ann-token", "/", async (pg) => { mock.releaseAsk(); await ask(Q.default, pg); await button("Citation 3", pg).click(); await pg.getByRole("region", { name: "Evidence" }).waitFor({ state: "visible" }); }, "sheet"],
  ["palette", "ann-token", "/", async (pg) => { await pg.keyboard.press("Control+k"); await pg.getByPlaceholder("Search screens, files and conversations, or ask").waitFor({ state: "visible" }); }, "sheet"],
  ["dev-panel", "dan-token", "/ask", async (pg) => { await button("Dev panel", pg).click(); await pg.getByRole("region", { name: "Dev panel" }).waitFor({ state: "visible" }); }, "sheet"],
];
for (const scheme of ["light", "dark"]) {
  test(`ui_phone_every_screen_and_sheet_meets_safaris_strips_without_a_line_${scheme}`, async () => {
    const W = 390, H = 664, TOP = 50, BOTTOM = 70;
    const across = Array.from({ length: 20 }, (_, i) => 5 + i * 20);
    const margins = [2, 6, 10, 380, 384, 388];
    const bad = [];
    for (const [name, token, at, then, kind] of EDGE_STATES) {
      const xs = kind === "screen" ? across : margins;
      const { c, pg } = await phone(W, H, scheme);
      try {
        if (token) await signIn(token, at, pg);
        else {
          await pg.goto(mock.url + at);
          await field(pg, "Dev token").waitFor({ state: "visible" });
        }
        if (then) await then(pg);
        await pg.waitForTimeout(1500);
        await pg.evaluate(([t, b]) => {
          const app = document.getElementById("app");
          app.style.top = `${t}px`;
          app.style.height = `calc(100dvh - ${t + b}px)`;
        }, [TOP, BOTTOM]);
        await pg.waitForTimeout(1000);
        if (EDGE_SHOTS) await pg.screenshot({ path: `${EDGE_SHOTS}/${name}-${scheme}.png` });
        const png = await pg.screenshot();
        // (a glass sheet's backdrop blur darkens its very last row in Chromium, where it reads past the app's box: a
        // sheet is read 3 rows in)
        const inside = kind === "screen" ? 1 : 3;
        const rows = await pixelsOf(png, [
          ...xs.map((x) => [x, H - BOTTOM - inside]), ...xs.map((x) => [x, H - BOTTOM + 2]),
          ...xs.map((x) => [x, TOP + inside - 1]), ...xs.map((x) => [x, TOP - 3]),
        ]);
        const n = xs.length;
        for (const [edge, strip, where] of [[rows.slice(0, n), rows.slice(n, 2 * n), "bottom"], [rows.slice(2 * n, 3 * n), rows.slice(3 * n), "top"]]) {
          const diffs = edge.map((e, i) => maxDiff(e, strip[i]));
          const off = diffs.filter((d) => d > 3).length;
          if (off > 0) {
            bad.push(`${name} ${where}: ${off} of ${n} points differ by up to ${Math.max(...diffs)} (app ${edge.map(String).join(" ")} / strip ${strip.map(String).join(" ")})`);
          }
        }
      } catch (e) {
        bad.push(`${name}: could not reach it: ${String(e.message ?? e).split("\n")[0]}`);
      } finally {
        await c.close();
      }
    }
    assert.deepEqual(bad, []);
  });
}

test("ui_phone_viewport_meta_covers_the_screen", async () => {
  const { c, pg } = await phone(390, 844);
  try {
    await pg.goto(mock.url + "/");
    await field(pg, "Dev token").waitFor({ state: "visible" });
    const meta = await pg.evaluate(() => document.querySelector('meta[name="viewport"]').content);
    assert.match(meta, /viewport-fit=cover/);
    // The app's box is as tall as the dynamic viewport, from the top.
    const css = await pg.evaluate(() => { const s = document.getElementById("app").style; return [s.height, s.bottom]; });
    assert.deepEqual(css.map((v) => v.replace("100vh", "100dvh")), ["100dvh", "auto"]);
  } finally {
    await c.close();
  }
});

/** The page-side check: text and boxes that escape their container, or the viewport. */
const OVERFLOW = (rootSel) => {
  const root = document.querySelector(rootSel);
  const vw = document.documentElement.clientWidth;
  const out = [];
  const cs = (e) => getComputedStyle(e);
  const transparent = (col) => !col || col === "transparent" || /rgba\(.*,\s*0\)$/.test(col);
  const isBox = (e) => {
    const s = cs(e);
    return ["Top", "Right", "Bottom", "Left"].some((k) => parseFloat(s[`border${k}Width`]) > 0 && s[`border${k}Style`] !== "none") || !transparent(s.backgroundColor);
  };
  const clipped = (e) => { const s = cs(e); return s.overflowX !== "visible" || s.overflowY !== "visible"; };
  const hscroll = (e) => { const s = cs(e); return s.overflowX === "auto" || s.overflowX === "scroll"; };
  const skip = (e) => !!e.closest(".nsh-live, .nsh-offscreen, .nsh-inert, [aria-hidden=true], .nsh-probe");
  const tw = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  for (let n; (n = tw.nextNode()); ) {
    const text = n.textContent.trim();
    const el = n.parentElement;
    if (!text || !el || skip(el)) continue;
    const range = document.createRange();
    range.selectNodeContents(n);
    const rects = [...range.getClientRects()].filter((q) => q.width > 0 && q.height > 0);
    if (!rects.length) continue;
    const box = { l: Math.min(...rects.map((q) => q.left)), r: Math.max(...rects.map((q) => q.right)) };
    let scrolls = false;
    for (let u = el; u && u !== root; u = u.parentElement) if (hscroll(u)) scrolls = true;
    if (scrolls) continue;
    if (box.r > vw + 1 || box.l < -1) { out.push(`past the screen: "${text.slice(0, 40)}" ${Math.round(box.l)}..${Math.round(box.r)} of ${vw}`); continue; }
    let clip = null;
    for (let a = el; a && a !== root; a = a.parentElement) {
      if (a !== el && clipped(a) && !clip) clip = a.getBoundingClientRect();
      if (!isBox(a)) continue;
      const q = a.getBoundingClientRect();
      const cut = clip && (box.r > clip.right + 1.5 || box.l < clip.left - 1.5) && clip.right <= q.right + 1.5 && clip.left >= q.left - 1.5;
      if ((box.r > q.right + 1.5 || box.l < q.left - 1.5) && !cut) out.push(`out of its box: "${text.slice(0, 40)}" ${Math.round(box.l)}..${Math.round(box.r)} in ${Math.round(q.left)}..${Math.round(q.right)}`);
      break;
    }
  }
  return out;
};

test("ui_overflow_check_catches_text_past_its_pill_and_the_screen", async () => {
  const { c, pg } = await phone(390, 844);
  try {
    await pg.goto(mock.url + "/");
    await pg.evaluate(() => {
      document.body.insertAdjacentHTML("beforeend", `<div id="selfroot"><div id="self" style="position:fixed;left:20px;top:300px;width:120px;border:1px solid #888;border-radius:12px;padding:4px"><span style="white-space:nowrap">What do we know about our Competitors?</span></div><div id="self2" style="position:fixed;left:330px;top:400px"><span style="white-space:nowrap">past the right edge</span></div></div>`);
    });
    const found = await pg.evaluate(`(${OVERFLOW})("#selfroot")`);
    assert.ok(found.some((m) => m.startsWith("out of its box")), `a pill's text running past it is found: ${found}`);
    assert.ok(found.some((m) => m.startsWith("past the screen")), `text past the screen is found: ${found}`);
  } finally {
    await c.close();
  }
});

const PHONE_SCREENS = [
  ["ask", "ann-token", "/", "What would you like to know"],
  ["a thread", "ann-token", "/t/t-contoso", "Contoso has been a customer"],
  ["files", "ann-token", "/vault", "Upload files"],
  ["a file", "ann-token", "/vault/f-policy", "Who can see it"],
  ["conflicts", "ann-token", "/conflicts", "Contoso payment terms disagree"],
  ["interviews", "ann-token", "/interview", "Start interview"],
  ["open questions", "ann-token", "/questions", "Open questions"],
  ["ontology", "lea-token", "/ontology", "Customer"],
  ["ledger", "lea-token", "/ledger", "Changes, last 14 days"],
  ["memory", "ann-token", "/memory", "Memory"],
  ["customise", "ann-token", "/settings/customise", "In effect now"],
  ["models", "lea-token", "/settings/models", "Current model"],
];
for (const [w, h] of [[320, 568], [390, 844], [430, 932]]) {
  test(`ui_phone_no_text_escapes_its_box_or_the_screen_at_${w}`, async () => {
    const { c, pg } = await phone(w, h);
    try {
      const bad = [];
      for (const [name, token, route, wait] of PHONE_SCREENS) {
        await signIn(token, route, pg);
        await pg.getByText(wait).or(pg.getByRole("button", { name: wait, exact: true })).first().waitFor({ state: "visible" });
        await pg.waitForTimeout(700);
        for (const m of await pg.evaluate(`(${OVERFLOW})("#app")`)) bad.push(`${name}: ${m}`);
      }
      // The More sheet and the command palette.
      await signIn("ann-token", "/", pg);
      await pg.getByRole("button", { name: "More", exact: true }).click();
      await pg.getByRole("button", { name: "Memory", exact: true }).waitFor({ state: "visible" });
      await pg.waitForTimeout(500);
      for (const m of await pg.evaluate(`(${OVERFLOW})("body")`)) bad.push(`More: ${m}`);
      await pg.keyboard.press("Escape");
      assert.deepEqual(bad, [], `text out of its box:\n${bad.join("\n")}`);
    } finally {
      await c.close();
    }
  });
}

test("ui_phone_ask_has_tidy_chips_no_keyboard_hint_and_44_point_actions", async () => {
  const { c, pg } = await phone(390, 844);
  try {
    await signIn("ann-token", "/", pg);
    await pg.getByText("What would you like to know").first().waitFor({ state: "visible" });
    assert.ok(!(await body(pg)).includes("Shift+Enter"), "a phone has no keyboard hint");
    // The suggestions are a full-width list, all of one width and one left edge, each wholly on screen.
    const chips = await Promise.all((await pg.getByRole("group", { name: "Suggested questions" }).getByRole("button").all()).map((b) => b.boundingBox()));
    assert.ok(chips.length >= 3, "suggestions");
    for (const q of chips) {
      near(q.x, chips[0].x, 0.6, "chips share a left edge");
      near(q.width, chips[0].width, 0.6, "chips share a width");
      assert.ok(q.x >= 0 && q.x + q.width <= 390, "a chip is on the screen");
      assert.ok(q.height >= 44, `a chip is at least 44 tall (${q.height})`);
    }
    for (const name of ["Attach: upload a file", "Attach: pick from the Vault", "Send"]) {
      const q = await pg.getByRole("button", { name, exact: true }).boundingBox();
      assert.ok(q.height >= 43.5 && q.width >= 43.5 || (name.startsWith("Attach") && q.height >= 43.5), `${name} is a 44-point target (${q.width}x${q.height})`);
    }
    // The send button says there is something to send once there is text.
    const quiet = await pg.getByRole("button", { name: "Send", exact: true }).screenshot();
    await composer(pg).fill("What is our refund policy?");
    await pg.waitForTimeout(300);
    const [idle, ready] = [await pixelsOf(quiet, [[22, 22]]), await pixelsOf(await pg.getByRole("button", { name: "Send", exact: true }).screenshot(), [[22, 22]])];
    assert.ok(maxDiff(idle[0], ready[0]) > 60, `the send button changes with text: ${idle[0]} then ${ready[0]}`);
    // The greeting names the person with a real name only.
    await pg.route("**/v1/me", async (route) => {
      const r = await route.fetch();
      await route.fulfill({ response: r, json: { ...(await r.json()), display_name: "Admin" } });
    });
    await pg.reload();
    await field(pg, "Dev token").fill("ann-token");
    await pg.getByRole("button", { name: "Sign in" }).click();
    await pg.getByText(/What would you like\s+to know\?/).first().waitFor({ state: "visible" });
    assert.ok(!(await body(pg)).includes("Admin"), "a role-like display name is not used");
  } finally {
    await c.close();
  }
});

test("ui_phone_top_bar_is_clear_over_a_large_title_and_has_no_hard_edge", async () => {
  const { c, pg } = await phone(390, 520);
  try {
    await signIn("ann-token", "/interview", pg);
    await pg.getByText("Start interview").first().waitFor({ state: "visible" });
    await pg.waitForTimeout(800);
    // The screen's name is shown once: as the large heading, not also in the bar (a clear bar's title has no opacity).
    const shownAtTop = () => pg.evaluate(() => [...document.querySelectorAll("#app *")].filter((e) => {
      if (![...e.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim() === "Interviews")) return false;
      let o = 1;
      for (let u = e; u; u = u.parentElement) o *= parseFloat(getComputedStyle(u).opacity);
      return o > 0.5 && e.getBoundingClientRect().top < 120;
    }).length);
    assert.equal(await shownAtTop(), 1, `"Interviews" appears once at the top, not twice`);
    // No hard line under the bar: down a column of pixels beside the content no neighbouring rows jump.
    const png = await pg.screenshot();
    const col = await pixelsOf(png, Array.from({ length: 40 }, (_, i) => [4, 40 + i * 2]));
    for (let i = 1; i < col.length; i++) assert.ok(maxDiff(col[i], col[i - 1]) <= 6, `a hard edge under the top bar at y=${40 + i * 2}: ${col[i - 1]} -> ${col[i]}`);
    // Once the content has scrolled under it, the bar is glass and carries the small title.
    await pg.evaluate(() => { const s = [...document.querySelectorAll(".nsh-scroll")].find((e) => e.scrollHeight > e.clientHeight + 20); s.scrollTop = 300; });
    await pg.waitForTimeout(700);
    let seen = false;
    for (let i = 0; i < 40 && !seen; i++) {
      seen = (await shownAtTop()) >= 2 || (await pg.evaluate(() => [...document.querySelectorAll("#app *")].some((e) => {
        if (![...e.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim() === "Interviews")) return false;
        let o = 1;
        for (let u = e; u; u = u.parentElement) o *= parseFloat(getComputedStyle(u).opacity);
        return o > 0.5 && e.getBoundingClientRect().top < 60;
      })));
      if (!seen) await pg.waitForTimeout(50);
    }
    assert.ok(seen, "the small title shows once the page has scrolled under the bar");
  } finally {
    await c.close();
  }
});

test("ui_phone_interviews_language_is_a_picker_of_names_and_topic_has_an_example", async () => {
  const { c, pg } = await phone(390, 844);
  try {
    await signIn("ann-token", "/interview", pg);
    await pg.getByText("Start interview").first().waitFor({ state: "visible" });
    assert.ok(await field(pg, "Topic").getAttribute("placeholder").then((p) => /example/i.test(p ?? ""), () => true), "an example in the topic box");
    assert.equal(await field(pg, "Language").count(), 0, "language is not a free-text box");
    const picker = pg.getByRole("button", { name: "Language", exact: true });
    await picker.getByText("English", { exact: true }).waitFor({ state: "visible" });
    await picker.click();
    await pg.getByRole("menuitem", { name: "German" }).click();
    await pg.getByRole("button", { name: "Language", exact: true }).getByText("German", { exact: true }).waitFor({ state: "visible" });
    await field(pg, "Topic").fill("Contoso payments");
    await button("Start interview", pg).click();
    await until(() => requests("POST", "/v1/interviews").length === 1, "the interview to start");
    assert.deepEqual(requests("POST", "/v1/interviews")[0].body, { topic: "Contoso payments", language: "de" });
  } finally {
    await c.close();
  }
});

// ---------------------------------------------------------------------------------------------------------
// Spec 0198: Markdown shown properly, and block editing where text is edited.

const MD_SAMPLE = `# Sales playbook

Always **confirm** the rebate in *writing*, see [the policy](https://example.com/policy) or [mail us](mailto:sales@example.com).

## Steps

1. Ask the customer
2. Write it down
   - a nested point
- [x] a done task
- [ ] an open task

> A quote that is long enough to wrap on a phone.

Some \`inline code\` and a block:

\`\`\`ts
const rebate: number = 3;
\`\`\`

| Name | Price | Notes |
|---|---|---|
| Alpha | 10 | the first one has long notes to make the table wide |
| Beta | 20 | second |

---

Closing paragraph.
`;

const addMd = (name = "Playbook.md", text = MD_SAMPLE, extra = {}) => mock.addFile({ id: `f-${name}`, name, mime: "text/markdown", text, ...extra });
const openFile = async (pg, name) => {
  await pg.getByRole("button", { name: `Open ${name}`, exact: true }).click();
  await pg.getByText("Text read from the file").first().waitFor({ state: "visible" });
};
const textBox = (pg) => pg.getByRole("group", { name: "Extracted text" });

test("ui_markdown_file_text_is_formatted_and_the_raw_toggle_shows_the_source", async () => {
  addMd();
  await openVault();
  await openFile(page, "Playbook.md");
  const box = textBox(page);
  await box.getByText("Sales playbook").first().waitFor({ state: "visible" });
  const shown = await box.innerText();
  for (const gone of ["# Sales playbook", "**confirm**", "*writing*", "](https://", "```", "| Name |", "|---|"]) assert.ok(!shown.includes(gone), `markup left in the text: ${gone}\n${shown}`);
  for (const kept of ["confirm", "Ask the customer", "a nested point", "a done task", "an open task", "A quote that is long enough", "inline code", "const", "Alpha", "Notes", "Closing paragraph."]) {
    assert.ok(shown.includes(kept), `missing ${kept}\n${shown}`);
  }
  // Structure: a heading is bigger than the text, bold is bold, a link is a link, a table has its own cells.
  const sizes = await box.evaluate((el) => {
    const px = (t) => { const n = [...el.querySelectorAll("*")].find((e) => e.children.length === 0 && e.textContent.trim() === t); return n ? parseFloat(getComputedStyle(n).fontSize) : 0; };
    const w = (t) => { const n = [...el.querySelectorAll("*")].find((e) => e.children.length === 0 && e.textContent.trim() === t); return n ? parseInt(getComputedStyle(n).fontWeight, 10) : 0; };
    return { heading: px("Sales playbook"), step: px("Ask the customer"), strong: w("confirm"), em: [...el.querySelectorAll("*")].some((e) => e.children.length === 0 && e.textContent.trim() === "writing" && getComputedStyle(e).fontStyle === "italic"), mono: [...el.querySelectorAll("*")].some((e) => e.textContent.trim() === "inline code" && /mono|Menlo|Consolas/i.test(getComputedStyle(e).fontFamily)) };
  });
  assert.ok(sizes.heading > sizes.step, `heading ${sizes.heading} not larger than text ${sizes.step}`);
  assert.ok(sizes.strong >= 600, `bold weight ${sizes.strong}`);
  assert.ok(sizes.em, "italic");
  assert.ok(sizes.mono, "inline code in the monospace face");
  assert.equal(await box.locator('a[href="https://example.com/policy"]').first().count(), 1, "the link is a link");
  // Raw shows the text as stored.
  await page.locator('[aria-label="Raw"]').first().click();
  await until(async () => (await box.innerText()).includes("# Sales playbook"), "the raw text");
  const raw = await box.innerText();
  assert.ok(raw.includes("**confirm**") && raw.includes("| Name | Price | Notes |") && raw.includes("```ts"), raw);
  // And back; Copy takes the whole text as stored.
  await page.locator('[aria-label="Formatted"]').first().click();
  await until(async () => !(await box.innerText()).includes("# Sales playbook"), "the formatted text");
  await ctx.grantPermissions(["clipboard-read", "clipboard-write"]);
  await button("Copy the text").click();
  await until(async () => (await page.evaluate(() => navigator.clipboard.readText())) === MD_SAMPLE, "the clipboard to hold the source");
});

test("ui_markdown_never_reads_html_and_never_fetches_remote_content", async () => {
  const evil = "https://evil.example";
  addMd("Hostile.md", `# Hostile

<script>window.__pwned = 1</script>

<img src="${evil}/x.png" onerror="window.__pwned = 2">

<iframe src="${evil}/frame"></iframe> and <b>not bold</b> and <a href="${evil}">raw anchor</a>

![tracking pixel](${evil}/pixel.png)

[script link](javascript:window.__pwned=3) [data link](data:text/html,<script>window.__pwned=4</script>) [path link](/v1/files/x)
`);
  const asked = [];
  page.on("request", (r) => asked.push(r.url()));
  await openVault();
  await openFile(page, "Hostile.md");
  const box = textBox(page);
  await box.getByText("Hostile").first().waitFor({ state: "visible" });
  await page.waitForTimeout(1000);
  const shown = await box.innerText();
  // The tags are characters on the page, not elements.
  assert.ok(shown.includes("<script>window.__pwned = 1</script>"), shown);
  assert.ok(shown.includes('<img src="https://evil.example/x.png"'), shown);
  assert.ok(shown.includes("<b>not bold</b>"), shown);
  assert.ok(shown.includes("tracking pixel"), "an image shows its alt text");
  assert.equal(await page.evaluate(() => window.__pwned), undefined, "script ran");
  assert.equal(await box.locator("script, iframe, img, object, embed").count(), 0, "a dangerous element in the text");
  assert.equal(await box.locator("[onerror], [onclick], [onload]").count(), 0, "an event attribute in the text");
  assert.deepEqual(asked.filter((u) => u.startsWith(evil)), [], "remote content was fetched");
  // None of the unsafe links is an anchor at all, and pressing their text does nothing.
  assert.equal(await box.locator('a[href^="javascript:"], a[href^="data:"], a[href^="/v1"]').count(), 0);
  for (const label of ["script link", "data link", "path link"]) {
    const popup = page.waitForEvent("popup", { timeout: 600 }).then(() => true, () => false);
    await box.getByText(label).first().click();
    assert.equal(await popup, false, `${label} opened something`);
  }
  assert.equal(await page.getByRole("group", { name: "Open this link?" }).count(), 0, "an unsafe link asked to open");
  assert.equal(await page.evaluate(() => window.__pwned), undefined);
});

test("ui_markdown_links_ask_first_and_open_in_a_new_tab_only_when_told", async () => {
  addMd();
  await openVault();
  await openFile(page, "Playbook.md");
  const box = textBox(page);
  const before = page.url();
  let popups = 0;
  ctx.on("page", () => { popups += 1; });
  await box.locator('a[href="https://example.com/policy"]').first().click();
  const ask = page.getByRole("group", { name: "Open this link?" });
  await ask.waitFor({ state: "visible" });
  assert.ok((await ask.innerText()).includes("example.com"), "the host is shown");
  assert.ok((await ask.innerText()).includes("opens in a new tab"), "an outside link is marked");
  assert.equal(page.url(), before, "the app navigated");
  await page.waitForTimeout(300);
  assert.equal(popups, 0, "it opened before it was told to");
  await button("Cancel opening the link").click();
  await ask.waitFor({ state: "hidden" });
  await box.locator('a[href="https://example.com/policy"]').first().click();
  const opened = ctx.waitForEvent("page");
  await button("Open example.com").click();
  const tab = await opened;
  assert.ok(tab.url().startsWith("https://example.com") || tab.url() === "about:blank", tab.url());
  assert.equal(await tab.evaluate(() => window.opener).catch(() => null), null, "the new tab can reach the app");
  assert.equal(page.url(), before);
  // A mail link says what it does.
  await box.locator('a[href^="mailto:"]').first().click();
  await ask.waitFor({ state: "visible" });
  assert.ok((await ask.innerText()).includes("sales@example.com") && (await ask.innerText()).includes("email"));
});

test("ui_markdown_a_megabyte_file_opens_in_pages_and_stays_fast", async () => {
  const para = (i) => `## Section ${i}\n\nParagraph ${i} with **bold**, \`code\` and a [link](https://example.com/${i}). ${"Lorem ipsum dolor sit amet. ".repeat(12)}\n\n- one ${i}\n- two ${i}\n\n\`\`\`js\nconst n${i} = ${i};\n\`\`\`\n`;
  let big = "# The big file\n\n";
  for (let i = 1; big.length < 1024 * 1024; i++) big += para(i) + "\n";
  assert.ok(big.length >= 1024 * 1024);
  addMd("Big.md", big);
  await openVault();
  const t0 = Date.now();
  await openFile(page, "Big.md");
  const box = textBox(page);
  await box.getByText("The big file").first().waitFor({ state: "visible" });
  const opened = Date.now() - t0;
  assert.ok(opened < 8000, `opening took ${opened} ms`);
  const nodes = () => box.evaluate((el) => el.querySelectorAll("*").length);
  const first = await nodes();
  assert.ok(first < 1500, `${first} elements for the first screen of a 1 MB file`);
  // "Show all" shows a page, not the file; each "Show more" adds one page.
  await button(/Show all \d+ lines/).first().click();
  await button("Show more of the text").waitFor({ state: "visible" });
  const t1 = Date.now();
  const text1 = await box.innerText();
  assert.ok(text1.length < 200000, `a page of ${text1.length} characters`);
  assert.ok(Date.now() - t1 < 4000);
  const n1 = await nodes();
  assert.ok(n1 < 12000, `${n1} elements after Show all`);
  const label = await button("Show more of the text").innerText();
  assert.match(label, /Show more \(\d[\d,]* of 1,0\d\d KB\)/);
  await button("Show more of the text").click();
  await until(async () => (await box.innerText()).length > text1.length, "another page");
  // The page stays responsive: a click on Show less is handled promptly.
  const t2 = Date.now();
  await button("Show less").click();
  await until(async () => !(await box.innerText()).includes("Section 40"), "the text to fold");
  assert.ok(Date.now() - t2 < 4000);
  // Copy still takes the whole file.
  await ctx.grantPermissions(["clipboard-read", "clipboard-write"]);
  await button("Copy the text").click();
  await until(async () => (await page.evaluate(() => navigator.clipboard.readText())).length === big.length, "the whole file on the clipboard");
});

test("ui_file_text_other_kinds_csv_table_code_and_plain_paragraphs", async () => {
  mock.addFile({ id: "f-sm", name: "Prices.csv", mime: "text/csv", text: 'sku,name,price\nA1,"Widget, large",10\nB2,Gadget,"2,000"\n' });
  mock.addFile({ id: "f-wide", name: "Wide.csv", mime: "text/csv", text: Array.from({ length: 30 }, (_, i) => `c${i}`).join(",") + "\n" + Array.from({ length: 30 }, (_, i) => i).join(",") });
  mock.addFile({ id: "f-code", name: "config.json", mime: "application/json", text: '{\n  "rebate": 3,\n  "tiers": ["standard", "gold"]\n}\n' });
  mock.addFile({ id: "f-plain", name: "Notes.txt", mime: "text/plain", text: "First paragraph\nstill the first.\n\nSecond paragraph with # not a heading and **no bold**." });
  await openVault();
  await openFile(page, "Prices.csv");
  let box = textBox(page);
  await box.getByText("Widget, large").first().waitFor({ state: "visible" });
  assert.ok((await box.innerText()).includes("2,000"));
  assert.ok(!(await box.innerText()).includes('"Widget'), "csv quotes left in");
  assert.ok((await page.locator('[aria-label="Table"]').count()) > 0, "the toggle names the table");
  await page.locator('[aria-label="Raw"]').first().click();
  await until(async () => (await box.innerText()).includes('A1,"Widget, large",10'), "raw csv");
  await button("Close file").click();
  await openFile(page, "Wide.csv");
  box = textBox(page);
  await box.getByText("too big to draw").first().waitFor({ state: "visible" });
  await button("Close file").click();
  await openFile(page, "config.json");
  box = textBox(page);
  await box.getByText('"rebate"').first().waitFor({ state: "visible" });
  assert.ok(await box.evaluate((el) => [...el.querySelectorAll("*")].some((e) => /mono|Menlo|Consolas/i.test(getComputedStyle(e).fontFamily))), "code in the monospace face");
  await button("Close file").click();
  await openFile(page, "Notes.txt");
  box = textBox(page);
  await box.getByText("Second paragraph").first().waitFor({ state: "visible" });
  const t = await box.innerText();
  assert.ok(t.includes("# not a heading") && t.includes("**no bold**"), "plain text is not read as Markdown");
  assert.ok(t.includes("First paragraph\nstill the first."), "a line break is kept");
});

test("ui_markdown_answers_keep_their_citations_and_read_no_html", async () => {
  await signIn("ann-token");
  mock.releaseAsk();
  await ask(Q.markdown);
  await visible("Credited against the");
  const shown = await body();
  for (const gone of ["## Rebate rules", "**3% volume rebate**", "`30,000`", "| Tier |", "|---|"]) assert.ok(!shown.includes(gone), `markup left in the answer: ${gone}`);
  assert.ok(shown.includes("Credited against the") && shown.includes("next invoice") && shown.includes("Gold"), shown);
  assert.ok(shown.includes("<b>not bold</b>"), "raw HTML is text");
  assert.equal(await page.locator('a[href^="javascript:"], img[src*="evil"]').count(), 0);
  // The citation chips inside the rendered text still work, in the middle of a sentence and after a list item.
  for (const n of [1, 2, 3]) await button(`Citation ${n}`).first().waitFor({ state: "visible" });
  await button("Citation 2").first().click();
  const panel = page.getByRole("region", { name: "Evidence" });
  await panel.waitFor({ state: "visible" });
  assert.ok((await panel.innerText()).includes("2"), "the evidence opened at the citation");
});

test("ui_phone_ask_greeting_does_not_run_under_the_top_bar_icons_at_320_by_568", async () => {
  const { c, pg } = await phone(320, 568);
  try {
    await signIn("ann-token", "/", pg);
    await pg.getByText("What would you like").first().waitFor({ state: "visible" });
    await pg.waitForTimeout(600);
    const g = await pg.getByText("What would you like").first().boundingBox();
    const icons = await Promise.all([button("Command palette", pg).boundingBox(), button("New question", pg).boundingBox()]);
    const barBottom = Math.max(...icons.map((b) => b.y + b.height));
    assert.ok(g.y >= barBottom, `the greeting (top ${g.y}) is under the icons (bottom ${barBottom})`);
    const tab = await tabBar(pg).boundingBox();
    const composer = await field(pg, "Question").boundingBox();
    assert.ok(composer.y + composer.height < tab.y, "the composer is under the tab bar");
    assert.ok(await pg.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), "horizontal overflow");
    // The suggestions that do not fit are left out rather than hidden under the bar.
    const sug = await pg.getByText("What do we know about our").evaluateAll((els) => els.map((e) => e.getBoundingClientRect().bottom));
    for (const b of sug) assert.ok(b <= tab.y + 1, "a suggestion runs under the tab bar");
  } finally {
    await c.close();
  }
});

const editorOf = (pg, label) => pg.locator(`textarea[aria-label="${label}"]`).first();
const saved = () => mock.state.memories.at(-1);

test("ui_block_editor_round_trips_markdown_and_saves_unchanged_text_exactly", async () => {
  const original = "## Pricing\n\n- Net 30 for **Contoso**\n- Net 45 for *Fabrikam*\n\n> Check the contract.\n\n1. First\n2. Second";
  mock.state.memories.push({ id: "mem-md", kind: "working_context", text: original, from_thread: null, created_at: "2026-12-01T10:00:00Z", updated_at: "2026-12-01T10:00:00Z" });
  await signIn("ann-token", "/memory");
  await visible("Pricing");
  // Shown formatted in the list.
  const list = await body();
  assert.ok(!list.includes("## Pricing") && !list.includes("**Contoso**"), "memory shows its markup");
  // Edit opens the block editor on the stored text; saving without a change sends the stored text byte for byte.
  await button("Edit memory: " + original).click();
  await editorOf(page, "Edit memory").waitFor({ state: "attached" });
  await page.getByText("Check the contract.").first().waitFor({ state: "visible" });
  await button("Save memory").click();
  await until(() => requests("PATCH", "/v1/memory/mem-md").length === 1, "the save");
  assert.equal(requests("PATCH", "/v1/memory/mem-md")[0].body.text, original, "text nobody edited changed");
  // Edit one word: the rest stays and the result is valid markdown that reads back the same.
  await button("Edit memory: " + original).click();
  const ed = editorOf(page, "Edit memory");
  await ed.waitFor({ state: "attached" });
  await page.getByText("Net 45 for").first().click();
  await page.keyboard.press("End");
  await page.keyboard.type(" today");
  await button("Save memory").click();
  await until(() => requests("PATCH", "/v1/memory/mem-md").length === 2, "the second save");
  const next = requests("PATCH", "/v1/memory/mem-md")[1].body.text;
  assert.ok(next.includes("## Pricing") && next.includes("**Contoso**") && next.includes("> Check the contract.") && next.includes("1. First"), next);
  assert.ok(/Net 45 for \*Fabrikam today\*/.test(next), next);
  assert.ok(!next.includes("<") && !next.includes("\\"), `odd characters in ${next}`);
});

test("ui_block_editor_markdown_shortcuts_and_the_slash_menu_make_blocks", async () => {
  await signIn("ann-token", "/memory");
  await button("Add a memory").click();
  const ed = editorOf(page, "New memory");
  await ed.waitFor({ state: "attached" });
  await page.getByText("Type / for blocks.").first().click().catch(() => undefined);
  await page.keyboard.type("# A heading");
  await page.keyboard.press("Enter");
  await page.keyboard.type("- one");
  await page.keyboard.press("Enter");
  await page.keyboard.type("two");
  await page.keyboard.press("Enter");
  await page.keyboard.press("Enter");
  await page.keyboard.type("/quo");
  const menu = page.getByRole("listbox", { name: "Blocks" });
  await menu.waitFor({ state: "visible" });
  assert.ok((await menu.innerText()).includes("Quote") && !(await menu.innerText()).includes("Table"), "the menu filters as you type");
  await page.keyboard.press("Enter");
  await page.keyboard.type("quoted words");
  await menu.waitFor({ state: "hidden" });
  await button("Save new memory").click();
  await until(() => requests("POST", "/v1/memory").length === 1, "the save");
  const text = requests("POST", "/v1/memory")[0].body.text;
  assert.match(text, /^# A heading\n\n[-*] one\n[-*] two\n\n> quoted words\s*$/, JSON.stringify(text));
});

test("ui_phone_block_editor_toolbar_has_44_point_targets_and_the_slash_menu_works_by_touch", async () => {
  const { c, pg } = await phone(390, 844);
  try {
    await signIn("ann-token", "/memory", pg);
    await button("Add a memory", pg).click();
    await editorOf(pg, "New memory").waitFor({ state: "attached" });
    const bar = pg.getByRole("toolbar", { name: "Formatting" });
    await bar.scrollIntoViewIfNeeded();
    const keys = await bar.getByRole("button").evaluateAll((els) => els.map((e) => { const r = e.getBoundingClientRect(); return { l: e.getAttribute("aria-label"), w: r.width, h: r.height }; }));
    assert.ok(keys.length >= 10, `${keys.length} keys`);
    for (const k of keys) assert.ok(k.w >= 43.5 && k.h >= 43.5, `${k.l} is ${k.w}x${k.h}`);
    assert.ok(await pg.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), "horizontal overflow");
    // A touch on a toolbar key makes the block.
    await button("Save new memory", pg).scrollIntoViewIfNeeded();
    await pg.mouse.wheel(0, 250);
    await pg.waitForTimeout(400);
    await pg.getByText("One sentence").first().tap();
    assert.equal(await pg.evaluate(() => document.activeElement?.getAttribute("aria-label")), "New memory", "a touch on the editor focuses it");
    await bar.getByRole("button", { name: "Bulleted list" }).tap();
    await pg.keyboard.type("by touch");
    await button("Save new memory", pg).tap();
    await until(() => requests("POST", "/v1/memory").length === 1, "the save");
    assert.match(requests("POST", "/v1/memory")[0].body.text, /^[-*] by touch\s*$/);
  } finally {
    await c.close();
  }
});

test("ui_editor_surfaces_correction_view_and_dev_request_use_the_block_editor", async () => {
  await openVault();
  await button("Open Returns policy.docx").click();
  await editorOf(page, "Your view of this file").waitFor({ state: "attached" });
  await page.getByText("Nobody has added").count();
  await editorOf(page, "Your view of this file").fill("The **warehouse** applies 14 days.");
  await button("Add your view").click();
  await until(() => (mock.state.perceptionBodies ?? []).length === 1, "the view");
  assert.match(mock.state.perceptionBodies.at(-1).text, /warehouse\*\* applies 14 days/);
  await visible("The warehouse applies 14 days.");
  assert.ok(!(await body()).includes("**warehouse**"), "a view shows its markup");
});

test("ui_markdown_and_editor_screenshots_are_written", async () => {
  addMd();
  mock.addFile({ id: "f-tbl", name: "Prices.csv", mime: "text/csv", text: "sku,name,price\nA1,Widget,10\nB2,Gadget,20\n" });
  const shot = (pg, name) => pg.screenshot({ path: path.join(shotDir, name) });
  for (const scheme of ["light", "dark"]) {
    const { c, pg } = await phone(390, 844, scheme);
    try {
      await pg.emulateMedia({ colorScheme: scheme });
      await signIn("ann-token", "/vault", pg);
      await pg.getByRole("button", { name: "Open Playbook.md", exact: true }).click();
      const box = textBox(pg);
      await box.getByText("Sales playbook").first().waitFor({ state: "visible" });
      await pg.waitForTimeout(600);
      await box.evaluate((el) => el.scrollIntoView({ block: "start" }));
      await pg.mouse.move(195, 500);
      await pg.mouse.wheel(0, -150);
      await pg.waitForTimeout(500);
      await shot(pg, `markdown-file-phone-${scheme}.png`);
      if (scheme === "light") {
        await pg.locator('[aria-label="Raw"]').first().click();
        await pg.waitForTimeout(500);
        await box.evaluate((el) => el.scrollIntoView({ block: "start" }));
        await pg.mouse.wheel(0, -150);
        await pg.waitForTimeout(400);
        await shot(pg, "markdown-raw-phone-light.png");
      }
      await pg.goto(mock.url + "/memory");
      await signIn("ann-token", "/memory", pg);
      await button("Add a memory", pg).click();
      await editorOf(pg, "New memory").waitFor({ state: "attached" });
      await pg.getByRole("button", { name: "Save new memory" }).scrollIntoViewIfNeeded();
      await pg.mouse.wheel(0, 250);
      await pg.waitForTimeout(400);
      await pg.getByText("One sentence").first().tap();
      await pg.keyboard.type("# Renewal notes");
      await pg.keyboard.press("Enter");
      await pg.keyboard.type("- net 30 for ");
      await pg.keyboard.type("Contoso");
      await pg.keyboard.press("Enter");
      await pg.keyboard.type("two");
      await pg.keyboard.press("Enter");
      await pg.keyboard.press("Enter");
      await pg.keyboard.type("/");
      await pg.getByRole("listbox", { name: "Blocks" }).waitFor({ state: "visible" });
      await pg.waitForTimeout(400);
      await shot(pg, `editor-slash-phone-${scheme}.png`);
      await pg.keyboard.press("Escape");
      await pg.getByRole("button", { name: "Save new memory" }).scrollIntoViewIfNeeded();
      await pg.waitForTimeout(400);
      await shot(pg, `editor-memory-phone-${scheme}.png`);
    } finally {
      await c.close();
    }
  }
  // Desktop: the file and the answer.
  await openVault();
  await openFile(page, "Playbook.md");
  await page.waitForTimeout(600);
  await shot(page, "markdown-file-desktop.png");
  await nav("Ask");
  await ask(Q.markdown);
  mock.releaseAsk();
  await visible("Credited against the");
  await page.waitForTimeout(700);
  await shot(page, "markdown-answer-desktop.png");
});

// --- Conflicts: the count, pages and the re-check (spec 0202) ------------------------------------------
const conflictLists = () => mock.log.filter((r) => r.method === "GET" && r.path.startsWith("/v1/conflicts?") && !r.path.includes("count=1")).map((r) => r.path);
const countCalls = () => requests("GET", "/v1/conflicts?count=1").length;
const rechecks = (m) => requests(m, "/v1/conflicts/recheck");
/** Real time: a poll is three seconds, and the app's timers are the page's own. */
const pollWait = (pg = page) => pg.waitForTimeout(3600);
const rshot = (pg, name) => pg.screenshot({ path: path.join(shotDir, name) });

test("ui_conflicts_badge_reads_the_count_route_and_never_the_list", async () => {
  mock.setOpenConflicts(120);
  await signIn("lea-token");
  await until(() => countCalls() >= 1, "the count");
  await visible("What would you like to know");
  // The badge shows all of it; the list was not read for it.
  await page.getByText("99+", { exact: true }).first().waitFor({ state: "visible" });
  assert.deepEqual(conflictLists(), [], "the list was asked for without the Conflicts screen");
  await nav("Questions").catch(() => {});
  await nav("Ask");
  assert.deepEqual(conflictLists(), [], "the list was asked for by another screen");
  // The Conflicts screen reads the count again and the first page, 50.
  const before = countCalls();
  await nav("Conflicts");
  await visible("Disagreement 1");
  await until(() => countCalls() > before, "the count on the screen's load");
  assert.deepEqual(conflictLists().filter((p) => !p.includes("include=closed")), ["/v1/conflicts?limit=50"]);
  // Resolving one reads the count again.
  mock.setOpenConflicts(3);
  const n = countCalls();
  await button("Winner: Statement A1").click();
  await button("Confirm").click();
  await visible("Resolved: Disagreement 1");
  await until(() => countCalls() > n, "the count after a resolve");
  await until(async () => (await page.getByRole("button", { name: "Conflicts", exact: true }).first().innerText()).includes("2"), "the badge to read 2");
});

test("ui_conflicts_page_in_order_with_show_more_and_the_closed_list_too", async () => {
  mock.setOpenConflicts(120);
  mock.setClosedConflicts(60);
  await signIn("ann-token");
  await nav("Conflicts");
  await visible("Disagreement 50");
  assert.ok(!(await body()).includes("Disagreement 51"), "more than the first page");
  assert.ok(!(await body()).includes("Settled 1"), "closed conflicts show before the open ones are all there");
  // Bringing the button into view is also the end of the page coming into view, which loads the page by itself: either is fine.
  const more = async (cursor, last) => {
    await button("Show more conflicts").click({ timeout: 2000 }).catch(() => {});
    await until(() => conflictLists().some((p) => p.endsWith(`cursor=${cursor}`)), `the page after ${cursor}`);
    await visible(last);
  };
  await more("o50", "Disagreement 100");
  await more("o100", "Disagreement 120");
  await until(async () => (await button("Show more conflicts").count()) === 0, "no button at the end of the list");
  const open = conflictLists().filter((p) => !p.includes("include=closed"));
  assert.deepEqual(open, ["/v1/conflicts?limit=50", "/v1/conflicts?limit=50&cursor=o50", "/v1/conflicts?limit=50&cursor=o100"]);
  // Pages are concatenated in order.
  const t = await body();
  let last = -1;
  for (const i of [1, 50, 51, 100, 101, 120]) {
    const at = t.indexOf(`Disagreement ${i}\n`);
    assert.ok(at > last, `Disagreement ${i} is out of order`);
    last = at;
  }
  // The closed list: 50 first, the rest on request.
  await visible("Settled 50");
  assert.ok(!(await body()).includes("Settled 51"));
  await button("Show more closed conflicts").click({ timeout: 2000 }).catch(() => {});
  await visible("Settled 60");
  assert.deepEqual(conflictLists().filter((p) => p.includes("include=closed")), [
    "/v1/conflicts?include=closed&limit=50",
    "/v1/conflicts?include=closed&limit=50&cursor=o50",
  ]);
});

test("ui_conflicts_load_the_next_page_when_the_end_scrolls_into_view", async () => {
  mock.setOpenConflicts(120);
  await signIn("ann-token");
  await nav("Conflicts");
  await visible("Disagreement 50");
  await page.mouse.move(700, 500);
  for (let i = 0; i < 40 && !conflictLists().some((p) => p.endsWith("cursor=o50")); i++) {
    await page.mouse.wheel(0, 6000);
    await page.waitForTimeout(150);
  }
  await until(() => conflictLists().some((p) => p.endsWith("cursor=o50")), "the second page, without a click");
  await visible("Disagreement 51");
});

test("ui_recheck_idle_running_done_with_polling_only_while_running_and_on_screen", async () => {
  await signIn("lea-token");
  await nav("Conflicts");
  await visible("Check saved statements again");
  await visible("No check of the saved statements has been started.");
  await page.waitForTimeout(600);
  await rshot(page, "conflicts-recheck-idle-desktop.png");
  await button("Check saved statements again").click();
  await visible("Checking saved statements");
  await visible("0 of 400 statements checked so far");
  assert.deepEqual(rechecks("POST").map((r) => r.body), [{}]);
  assert.equal(await button("Check saved statements again").count(), 0, "the action is offered while a pass runs");
  // Three seconds later it asks again, and shows what the server now says.
  mock.recheckSet({ statements_checked: 120, model_calls: 120, conflicts_found: 2, contradictions_found: 3 });
  await visible("120 of 400 statements checked so far. 2 new conflicts found.");
  await rshot(page, "conflicts-recheck-running-desktop.png");
  // Leaving the screen stops the polling.
  await nav("Ask");
  const left = rechecks("GET").length;
  await pollWait();
  assert.equal(rechecks("GET").length, left, "polled while the Conflicts screen was closed");
  // Back: it reads again at once and goes on.
  await nav("Conflicts");
  await until(() => rechecks("GET").length > left, "a read on return");
  mock.recheckSet({ status: "done", statements_checked: 400, model_calls: 400, conflicts_found: 3, finished_at: "2026-12-05T10:04:00+00:00" });
  await visible("Check finished");
  await visible("Checked 400 statements. 3 new conflicts found.");
  await page.waitForTimeout(600);
  await rshot(page, "conflicts-recheck-done-desktop.png");
  // A finished pass is not polled.
  const done = rechecks("GET").length;
  await pollWait();
  assert.equal(rechecks("GET").length, done, "polled after the pass ended");
  assert.equal(await button("Check saved statements again").count(), 1);
});

test("ui_recheck_a_pass_that_found_conflicts_brings_them_into_the_list", async () => {
  await signIn("lea-token");
  await nav("Conflicts");
  await button("Check saved statements again").click();
  await visible("Checking saved statements");
  mock.setOpenConflicts(2);
  mock.recheckSet({ status: "done", statements_checked: 400, conflicts_found: 2 });
  await visible("Disagreement 2");
});

test("ui_recheck_stopped_at_the_limit_says_how_many_statements_were_not_reached", async () => {
  await signIn("lea-token");
  await nav("Conflicts");
  await button("Check saved statements again").click();
  await visible("Checking saved statements");
  mock.recheckSet({ status: "stopped_at_cap", statements_checked: 310, model_calls: 500, max_model_calls: 500, conflicts_found: 1, statements_unchecked: 4 });
  await visible("Stopped at the limit");
  await visible("Stopped at the limit of 500 model calls. 90 statements were not reached; the next check carries on from there. 1 new conflict found.");
  await visible("4 statements got no usable answer from the model");
  await page.waitForTimeout(600);
  await rshot(page, "conflicts-recheck-stopped-desktop.png");
  assert.equal(await button("Check saved statements again").count(), 1, "a stopped pass can be started again");
});

test("ui_recheck_failed_and_a_refused_start_are_said_in_words", async () => {
  await signIn("lea-token");
  await nav("Conflicts");
  mock.state.recheckRefuse = { status: 429, code: "quota_exceeded" };
  await button("Check saved statements again").click();
  await visible("The model quota for today is spent");
  mock.state.recheckRefuse = null;
  await button("Check saved statements again").click();
  await visible("Checking saved statements");
  mock.recheckSet({ status: "failed", statements_checked: 40, conflicts_found: 0 });
  await visible("The check failed");
  await visible("It stopped after 40 of 400 statements. 0 new conflicts found before it stopped. Start it again to carry on.");
  await page.waitForTimeout(600);
  await rshot(page, "conflicts-recheck-failed-desktop.png");
});

test("ui_recheck_everything_again_warns_first_and_a_pass_already_running_is_shown_not_an_error", async () => {
  await signIn("lea-token");
  await nav("Conflicts");
  await visible("No check of the saved statements has been started.");
  await button("Check everything again").click();
  await visible("It costs model calls");
  assert.equal(rechecks("POST").length, 0, "started before the warning was confirmed");
  await page.waitForTimeout(500);
  await rshot(page, "conflicts-recheck-warning-desktop.png");
  await button("Cancel").click();
  assert.ok(!(await body()).includes("It costs model calls"));
  await button("Check everything again").click();
  await button("Check everything", ).click();
  await visible("0 of 800 statements checked so far");
  assert.deepEqual(rechecks("POST").map((r) => r.body), [{ full: true }]);
  // Another admin started one while this page showed a finished pass: the 409 shows the running one.
  mock.recheckSet({ status: "done", statements_checked: 800 });
  await nav("Ask");
  await nav("Conflicts");
  await visible("Check finished");
  mock.recheckSet({ status: "running", pass: "pass-other", statements_checked: 5, statements_total: 400, full: false });
  await button("Check saved statements again").click();
  await visible("5 of 400 statements checked so far");
  assert.ok(!(await body()).includes("recheck_running"), "a 409 shown as an error");
  assert.ok(!(await body()).includes("HTTP 409"), "a 409 shown as an error");
});

test("ui_recheck_is_not_offered_to_a_member", async () => {
  await signIn("ann-token");
  await nav("Conflicts");
  await visible("Contoso payment terms disagree");
  assert.equal(await button("Check saved statements again").count(), 0);
  assert.equal(await button("Check everything again").count(), 0);
  assert.ok(!(await body()).includes("Saved statements"));
  await page.waitForTimeout(500);
  assert.equal(rechecks("GET").length, 0, "a member read the re-check");
});

test("ui_recheck_on_a_phone_screenshots", async () => {
  const { c, pg } = await phone(390, 844);
  try {
    await signIn("lea-token", "/conflicts", pg);
    await pg.getByText("Check saved statements again").first().waitFor({ state: "visible" });
    await pg.waitForTimeout(700);
    await rshot(pg, "conflicts-recheck-idle-phone.png");
    await pg.getByRole("button", { name: "Check everything again", exact: true }).click();
    await pg.getByText("It costs model calls").first().waitFor({ state: "visible" });
    await pg.waitForTimeout(500);
    await rshot(pg, "conflicts-recheck-warning-phone.png");
    await pg.getByRole("button", { name: "Cancel", exact: true }).click();
    await pg.getByRole("button", { name: "Check saved statements again", exact: true }).click();
    await pg.getByText("0 of 400 statements checked so far").first().waitFor({ state: "visible" });
    mock.recheckSet({ statements_checked: 150, conflicts_found: 1 });
    await pg.getByText("150 of 400 statements checked so far").first().waitFor({ state: "visible" });
    await pg.waitForTimeout(500);
    await rshot(pg, "conflicts-recheck-running-phone.png");
    mock.recheckSet({ status: "stopped_at_cap", statements_checked: 310, model_calls: 500, max_model_calls: 500 });
    await pg.getByText("90 statements were not reached").first().waitFor({ state: "visible" });
    await pg.waitForTimeout(500);
    await rshot(pg, "conflicts-recheck-stopped-phone.png");
    // No text escapes its box.
    const wide = await pg.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
    assert.ok(wide <= 1, `the page scrolls sideways by ${wide}`);
  } finally {
    await c.close();
  }
});


// ---------------------------------------------------------------------------------------
// Text stays in its box on a phone (spec 0203).

// Item 1, the cause: nsh measures text on canvas at the font size times the pixel ratio and draws it in the DOM at the plain
// size (nsh.js `measureWidth`). A font whose widths depend on its size (an optical-size axis: SF on an iPhone, the system
// font of iOS) is then measured at the wrong size. This registers a real variable font with an `opsz` axis (Adwaita Sans,
// OFL, subset to "H": tests/fonts) as the app's first named family and asks the page's own measuring path what it measures.
// The widths it must give are what a DOM run of the same font draws.
test("ui_text_is_measured_as_the_dom_draws_it", async () => {
  const data = fs.readFileSync(path.join(here, "fonts", "AdwaitaSans-Var-Subset.ttf")).toString("base64");
  for (const ratio of [2, 3]) {
    const c = await browser.newContext({ viewport: { width: 393, height: 852 }, deviceScaleFactor: ratio, isMobile: true, hasTouch: true });
    const pg = await c.newPage();
    pg.setDefaultTimeout(LONG);
    await pg.goto(mock.url + "/"); // the page host (host.js) runs before the app starts
    await field(pg, "Dev token").waitFor({ state: "visible" });
    const result = await pg.evaluate(async (data) => {
      const face = new FontFace("Ad", `url(data:font/ttf;base64,${data})`, { weight: "100 900" });
      await face.load();
      document.fonts.add(face);
      const ratio = devicePixelRatio;
      const out = [];
      for (const size of [13, 15, 16, 20]) {
        const font = `400 ${size}px Ad, sans-serif`;
        // What nsh.js `measureWidth` does: the context's font at size * ratio, the width divided by the ratio.
        const cx = document.createElement("canvas").getContext("2d");
        cx.font = font.replace(/(\d*\.?\d+)px/, (_, s) => `${s * ratio}px`);
        const measured = cx.measureText("HHHHHHHHHH").width / ratio;
        const run = document.createElement("span");
        run.style.cssText = `position:absolute;white-space:pre;font:${font}`;
        run.textContent = "HHHHHHHHHH";
        document.body.append(run);
        const drawn = run.getBoundingClientRect().width;
        run.remove();
        out.push({ size, measured, drawn });
      }
      return out;
    }, data);
    for (const r of result) {
      assert.ok(Math.abs(r.measured - r.drawn) < 0.05, `ratio ${ratio}, ${r.size}px: measured ${r.measured}, the DOM draws ${r.drawn}`);
    }
    await c.close();
  }
});

/** Every screen a phone shows, signed in as who sees it, and what waits for it. Each ends with the box it should sit in. */
const SWEEP = [
  ["ask", "ann-token", "/", async (pg) => pg.getByText("What would you like to know, Ann?").first().waitFor({ state: "visible" })],
  ["thread", "ann-token", "/t/t-contoso", async (pg) => pg.getByText("Contoso has been a customer").first().waitFor({ state: "visible" })],
  ["vault", "ann-token", "/vault", async (pg) => pg.getByRole("button", { name: "Upload files", exact: true }).waitFor({ state: "visible" })],
  ["file", "ann-token", "/vault/f-draft", async (pg) => pg.getByText("Who can see it").first().waitFor({ state: "visible" })],
  ["company file", "ann-token", "/vault/f-policy", async (pg) => pg.getByText("Who can see it").first().waitFor({ state: "visible" })],
  ["conflicts", "lea-token", "/conflicts", async (pg) => pg.getByText("This one is right").first().waitFor({ state: "visible" })],
  ["interviews", "ann-token", "/interview", null],
  ["questions", "ann-token", "/questions", async (pg) => pg.getByText("Open questions").first().waitFor({ state: "visible" })],
  ["ontology", "lea-token", "/ontology", async (pg) => pg.getByText("Customer").first().waitFor({ state: "visible" })],
  ["ledger", "lea-token", "/ledger", async (pg) => pg.getByText("Changes, last 14 days").first().waitFor({ state: "visible" })],
  ["memory", "ann-token", "/memory", null],
  ["customise", "ann-token", "/settings/customise", async (pg) => pg.getByText("In effect now").first().waitFor({ state: "visible" })],
  ["models", "lea-token", "/settings/models", async (pg) => pg.getByText("Current model").first().waitFor({ state: "visible" })],
];

/** The answer to a question with a disagreement and citations, the steps while it works, and the file's share control. */
async function sweepFlows(pg, check) {
  await signIn("ann-token", "/", pg);
  await composer(pg).fill(Q.default);
  await pg.keyboard.press("Enter");
  await pg.getByText("Let me look through").first().waitFor({ state: "visible" });
  mock.releaseTools();
  await pg.getByText("Checking for disagreements").first().waitFor({ state: "visible" });
  await check("steps while it works");
  mock.releaseAsk();
  await pg.getByText("Searched, read").first().waitFor({ state: "visible" });
  await check("answer");
  await pg.getByRole("button", { name: "Show steps", exact: true }).click();
  await check("steps shown");
  await composer(pg).fill(Q.payment);
  await pg.keyboard.press("Enter");
  await pg.getByText("People disagree about this").first().waitFor({ state: "visible" });
  await pg.waitForTimeout(600);
  await check("answer with a disagreement");
  await signIn("ann-token", "/vault/f-draft", pg);
  await pg.getByText("Who can see it").first().waitFor({ state: "visible" });
  await pg.getByRole("button", { name: "Share", exact: true }).click();
  await pg.getByRole("searchbox", { name: "Search teams" }).or(pg.locator('input[aria-label="Search teams"]')).first().waitFor({ state: "visible" });
  await check("share list open");
}

test("ui_no_text_leaves_its_box_on_any_screen_at_any_phone_width", async () => {
  const bad = [];
  for (const width of [320, 375, 393, 430]) {
    // The condition of item 1 forced: canvas text measured narrower than the DOM draws it, at a pixel ratio of 3.
    const c = await browser.newContext({ viewport: { width, height: 852 }, deviceScaleFactor: 3, isMobile: true, hasTouch: true });
    await forceNarrowMeasure(c);
    const pg = await c.newPage();
    pg.setDefaultTimeout(LONG);
    const check = async (name) => {
      await pg.waitForTimeout(500);
      for (const f of await overflowing(pg)) bad.push(`${width} wide, ${name}: "${f.text}" passes ${f.passes}`);
    };
    mock.reset();
    for (const [name, token, route, ready] of SWEEP) {
      await signIn(token, route, pg);
      if (ready) await ready(pg);
      else await pg.waitForTimeout(1200);
      await check(name);
    }
    mock.reset();
    mock.releaseTools();
    await sweepFlows(pg, check);
    await c.close();
  }
  assert.deepEqual(bad, [], `text leaves its box:\n${bad.slice(0, 40).join("\n")}`);
});

// The check itself fails on text that does leave its box: the same screens without the page host's fix (the engine's own
// canvas answer, narrower than the DOM draws) must show overflow, or the check above proves nothing.
test("ui_the_overflow_check_sees_text_measured_too_narrow", async () => {
  const c = await browser.newContext({ viewport: { width: 393, height: 852 }, deviceScaleFactor: 3, isMobile: true, hasTouch: true });
  await forceNarrowMeasure(c);
  // The page host replaced by one that does nothing: what a page without the fix measures.
  await c.route("**/host.*.js", (route) => route.fulfill({ status: 200, contentType: "text/javascript", body: "export async function createHost(){return{call(){},post(){}}}" }));
  const pg = await c.newPage();
  pg.setDefaultTimeout(LONG);
  await signIn("ann-token", "/t/t-contoso", pg);
  await pg.getByText("Contoso has been a customer").first().waitFor({ state: "visible" });
  await pg.waitForTimeout(600);
  await assert.rejects(assertNoOverflow(pg, "without the host fix"), /leave their box/);
  await c.close();
});
