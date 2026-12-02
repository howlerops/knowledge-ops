// Playwright checks for the built app. Run with `node tests/run.mjs` (see README.md).
// Each test gets a fresh browser context and a reset mock API.
import test, { before, after, beforeEach, afterEach } from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { startMock, Q } from "./mock-api.mjs";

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
const askPaths = () => requests("POST", "/v1/ask");

async function signIn(token, startPath = "/", pg = page) {
  await pg.goto(mock.url + startPath);
  await field(pg, "Dev token").fill(token);
  await pg.getByRole("button", { name: "Sign in" }).click();
  await button("New question", pg).waitFor({ state: "visible" }).catch(async () => {
    await button("Open menu", pg).waitFor({ state: "visible" });
  });
}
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
  assert.equal(askPaths()[0].body.question, "first line\nsecond line");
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

test("ui_stream_error_keeps_content_and_retry_works", async () => {
  await signIn("ann-token");
  await ask(Q.error);
  await visible("the model provider failed (model_unavailable)");
  await visible("Let me look through what's recorded");
  await visible("searching for break");
  await button("Try again").click();
  await until(() => askPaths().length === 2, "the second request");
  assert.deepEqual(askPaths().map((r) => r.body.question), [Q.error, Q.error]);
  await visible("the model provider failed (model_unavailable)");
});

test("ui_history_sent_with_follow_up", async () => {
  await signIn("ann-token");
  mock.releaseAsk();
  await ask(Q.default);
  await visible("Northwind has 42 active customers");
  await ask(Q.payment);
  await visible("People disagree about this");
  const [first, second] = askPaths().map((r) => r.body);
  assert.deepEqual(first, { question: Q.default, history: [] });
  assert.equal(second.question, Q.payment);
  assert.equal(second.history.length, 1);
  assert.equal(second.history[0].question, Q.default);
  assert.ok(second.history[0].answer.startsWith("Northwind has 42 active customers"));
});

test("ui_suggestions_come_from_ontology", async () => {
  await signIn("ann-token");
  for (const t of ["Customers", "Contracts", "Products"]) await visible(`What do we know about our ${t}?`);
  await visible("What do people disagree about?");
  assert.ok(!(await body()).includes("Suppliers?"), "more than four suggestions");
  mock.releaseAsk();
  await button("What do we know about our Customers?").click();
  await until(() => askPaths().length === 1, "the request");
  assert.equal(askPaths()[0].body.question, "What do we know about our Customers?");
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
  // A member gets a 403 on the ledger: the row stays and is marked.
  await nav("Ledger");
  await visible("not permitted (forbidden, HTTP 403)");
  await visible("The ledger is for leads and owners");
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
  await button("Renewal").waitFor({ state: "visible" });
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
  await button("Open menu", pg).click();
  await pg.getByText("Open questions").first().waitFor({ state: "visible" });
  await button("Ask", pg).click();
  await pg.getByText("Open questions").first().waitFor({ state: "hidden" });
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
  assert.ok(found.bg.includes("rgb(16, 17, 20)"), `page bg missing: ${found.bg}`);
  assert.ok(found.bg.includes("rgb(23, 25, 29)"), "surface missing");
  assert.ok(found.fg.includes("rgb(232, 234, 238)"), `text colour missing: ${found.fg}`);
  assert.ok(!found.bg.includes("rgb(250, 250, 251)"), "light page colour in dark mode");
  await dark.close();
});

// The screenshots of the spec, at deviceScaleFactor 2 (the phone at its own).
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
});
