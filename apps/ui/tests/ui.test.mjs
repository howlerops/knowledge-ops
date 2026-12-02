// Playwright checks for the built app. Run with `node tests/run.mjs` (see README.md).
// Each test gets a fresh browser context and a reset mock API.
import test, { before, after, beforeEach, afterEach } from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { startMock } from "./mock-api.mjs";

const require = createRequire(import.meta.url);
const { chromium } = require("playwright");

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
  ctx = await browser.newContext({ viewport: { width: 1100, height: 760 }, deviceScaleFactor: 2 });
  page = await ctx.newPage();
  page.setDefaultTimeout(LONG);
});
afterEach(async () => {
  await ctx.close();
});

const text = (t, opts) => page.getByText(t, { exact: false, ...opts }).first();
const visible = async (t) => text(t).waitFor({ state: "visible" });
const body = () => page.evaluate(() => document.body.innerText);
const requests = (method, p) => mock.log.filter((r) => r.method === method && r.path === p);

async function signIn(token, startPath = "/") {
  await page.goto(mock.url + startPath);
  await field(page, "Dev token").fill(token);
  await page.getByRole("button", { name: "Sign in" }).click();
  await visible("Signed in as");
}
// Labels also appear on the text drawn above a field, so address the field itself.
const field = (pg, label) => pg.locator(`input[aria-label="${label}"], textarea[aria-label="${label}"]`);
const nav = (name) => page.getByRole("button", { name, exact: true }).click();

test("ui_sign_in_shows_person", async () => {
  await page.goto(mock.url + "/");
  await field(page, "Dev token").fill("wrong");
  await page.getByRole("button", { name: "Sign in" }).click();
  await visible("missing or invalid bearer token (unauthorized, HTTP 401)");
  await field(page, "Dev token").fill("ann-token");
  await page.getByRole("button", { name: "Sign in" }).click();
  await visible("Signed in as Ann (member)");
  assert.equal(requests("GET", "/v1/me").at(-1).auth, "ann-token");
  // The token is kept in memory only.
  const stored = await page.evaluate(() => JSON.stringify([{ ...localStorage }, { ...sessionStorage }]));
  assert.ok(!stored.includes("ann-token"), `token found in web storage: ${stored}`);
});

test("ui_ask_shows_ack_before_answer", async () => {
  await signIn("ann-token");
  await field(page, "Question").fill("What are Acme's payment terms?");
  await page.getByRole("button", { name: "Ask the question" }).click();
  // The stream is paused after `ack`: the ack is on screen, no answer text exists yet.
  await visible("Looking into it.");
  let t = await body();
  assert.ok(!t.includes("Acme pays net 30"), `answer text before the stream was released: ${t}`);
  assert.ok(!t.includes("tool search"), "tool line before release");
  await page.screenshot({ path: path.join(shotDir, "ask-paused.png") });
  // Two tool steps arrive, still no answer.
  mock.releaseTools();
  await visible("tool search: 3 candidate nodes");
  await visible("tool compose: 2 claims");
  t = await body();
  assert.ok(!t.includes("Acme pays net 30 [1]"), "answer text before it was sent");
  await page.screenshot({ path: path.join(shotDir, "ask-mid-stream.png") });
  // Then the answer with numbered citations and the disagreement note.
  mock.releaseAsk();
  await visible("Acme pays net 30 [1], though one source says net 60 [2].");
  await visible("[1] Acme pays net 30. (90%, fact)");
  await visible("[2] Acme pays net 60. (40%, fact)");
  await visible("Disagreement: 1 open conflict(s)");
  assert.deepEqual(requests("POST", "/v1/ask").at(-1).body, { question: "What are Acme's payment terms?" });
  assert.equal(requests("POST", "/v1/ask").at(-1).auth, "ann-token");
});

test("ui_ask_stream_error_keeps_what_arrived", async () => {
  await signIn("ann-token");
  await field(page, "Question").fill("break");
  await page.getByRole("button", { name: "Ask the question" }).click();
  await visible("the model provider failed (model_unavailable)");
  await visible("Looking into it.");
  await visible("tool search: searching for break");
});

test("ui_interview_reply_roundtrip", async () => {
  await signIn("ann-token");
  await nav("Interview");
  await field(page, "Topic").fill("Acme payments");
  await page.getByRole("button", { name: "Start interview" }).click();
  await visible("Tell me about how Acme pays invoices.");
  assert.deepEqual(requests("POST", "/v1/interviews")[0].body, { topic: "Acme payments", language: "en" });
  assert.ok(requests("POST", "/v1/interviews/iv-1/start").length === 1);
  // A normal reply.
  await field(page, "Your reply").fill("They pay in 30 days.");
  await page.getByRole("button", { name: "Send" }).click();
  await visible("Thanks. Anything else? (1)");
  await visible("They pay in 30 days.");
  // A confidential reply: the toggle reaches the API.
  await page.locator('[role="switch"][aria-label="Confidential"]').click();
  await field(page, "Your reply").fill("Off the record: they pay late.");
  await page.getByRole("button", { name: "Send" }).click();
  await visible("Thanks. Anything else? (2)");
  await visible("You (confidential)");
  const replies = requests("POST", "/v1/interviews/iv-1/reply").map((r) => r.body);
  assert.deepEqual(replies, [
    { text: "They pay in 30 days.", language: "en", confidential: false },
    { text: "Off the record: they pay late.", language: "en", confidential: true },
  ]);
  await page.getByRole("button", { name: "Finish" }).click();
  await visible("Interview completed (2 replies).");
  assert.equal(requests("POST", "/v1/interviews/iv-1/complete").length, 1);
});

test("ui_enter_during_ime_composition_does_not_submit", async () => {
  await signIn("ann-token");
  await nav("Interview");
  await field(page, "Topic").fill("Acme payments");
  await page.getByRole("button", { name: "Start interview" }).click();
  await visible("Tell me about how Acme pays invoices.");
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
  await visible("Thanks. Anything else? (1)");
  assert.equal(requests("POST", "/v1/interviews/iv-1/reply")[0].body.text, "你好");
});

test("ui_conflict_resolve_sends_winner_and_note", async () => {
  await signIn("lea-token");
  await nav("Conflicts");
  await visible("Acme pays net 30.");
  await visible("Acme pays net 60.");
  await page.screenshot({ path: path.join(shotDir, "conflicts.png") });
  await field(page, "Note").fill("The signed contract says net 30.");
  await page.getByRole("button", { name: "Winner: Acme pays net 30." }).click();
  await visible("Resolved conflict conflict-1 (winner chosen, commit c-resolved).");
  const r = requests("POST", "/v1/conflicts/conflict-1/resolve");
  assert.equal(r.length, 1);
  assert.deepEqual(r[0].body, { winner: "claim-a", note: "The signed contract says net 30." });
  await visible("No open conflicts.");
});

test("ui_conflict_both_stand_sends_null_winner", async () => {
  await signIn("lea-token");
  await nav("Conflicts");
  await field(page, "Note").fill("Different customers.");
  await page.getByRole("button", { name: "Both stand" }).click();
  await visible("Resolved conflict conflict-1 (both stand");
  assert.deepEqual(requests("POST", "/v1/conflicts/conflict-1/resolve")[0].body, { winner: null, note: "Different customers." });
});

test("ui_api_error_is_shown_not_swallowed", async () => {
  await signIn("ann-token"); // a member: resolving needs a lead
  await nav("Conflicts");
  await visible("Acme pays net 30.");
  await page.getByRole("button", { name: "Winner: Acme pays net 30." }).click();
  await visible("not permitted (forbidden, HTTP 403)");
  assert.equal(requests("POST", "/v1/conflicts/conflict-1/resolve").length, 1);
  await visible("Acme pays net 30."); // still listed, not reported as resolved
  assert.ok(!(await body()).includes("Resolved conflict"));
});

test("ui_ontology_diff_and_merge", async () => {
  await signIn("lea-token");
  await nav("Ontology");
  await visible("No types yet.");
  await visible("ontology/first");
  await page.getByRole("button", { name: "Review ontology/first" }).click();
  await visible("+ type Company: A company");
  await visible("- type Legacy");
  assert.ok(page.url().endsWith("/ontology?branch=ontology%2Ffirst"), page.url());
  assert.equal(requests("GET", "/v1/branches/ontology/first/diff").length, 1);
  await page.getByRole("button", { name: "Merge ontology/first" }).click();
  await visible("Merged ontology/first: fast_forward (commit c-merged).");
  await visible("Company: A company (name)");
  assert.equal(requests("POST", "/v1/branches/ontology/first/merge").length, 1);
});

test("ui_ontology_propose_form", async () => {
  await signIn("lea-token");
  await nav("Ontology");
  await field(page, "Transcript").fill("We sell to companies and sign contracts.");
  await field(page, "Slug").fill("second");
  await page.getByRole("button", { name: "Propose ontology" }).click();
  await visible("Proposed branch ontology/second.");
  assert.deepEqual(requests("POST", "/v1/ontology/proposals")[0].body, {
    transcript: "We sell to companies and sign contracts.", slug: "second",
  });
  await visible("Branch ontology/second");
});

test("ui_ledger_lists_commits", async () => {
  await signIn("lea-token");
  await nav("Ledger");
  await visible("interview reply");
  await visible("actor system · cause interview iv-1");
  await visible("change number 1");
  assert.equal(requests("GET", "/v1/ledger?limit=200").length, 1);
});

test("ui_ledger_and_questions_are_virtualised", async () => {
  await signIn("lea-token");
  await nav("Questions");
  await visible("Question 0: what is the term for supplier 0?");
  const count = await page.evaluate(() => document.querySelectorAll("*").length);
  assert.ok(count < 1500, `2000 questions made ${count} DOM nodes`);
  await nav("Ledger");
  await visible("interview reply");
  const count2 = await page.evaluate(() => document.querySelectorAll("*").length);
  assert.ok(count2 < 1500, `200 ledger rows made ${count2} DOM nodes`);
});

test("ui_ledger_error_for_member_is_shown", async () => {
  await signIn("ann-token");
  await nav("Ledger");
  await visible("not permitted (forbidden, HTTP 403)");
});

test("ui_deep_link_survives_navigation", async () => {
  await signIn("ann-token");
  await nav("Conflicts");
  await visible("Acme pays net 30.");
  assert.equal(new URL(page.url()).pathname, "/conflicts");
  await nav("Ask");
  assert.equal(new URL(page.url()).pathname, "/ask");
  await page.goBack();
  await visible("Acme pays net 30."); // the Conflicts screen again
  assert.equal(new URL(page.url()).pathname, "/conflicts");
  await page.goForward();
  await field(page, "Question").waitFor({ state: "visible" });
  assert.equal(new URL(page.url()).pathname, "/ask");
  // A reload needs a new sign-in, then lands on the same screen.
  await nav("Ledger");
  await page.reload();
  await field(page, "Dev token").waitFor({ state: "visible" });
  await field(page, "Dev token").fill("lea-token");
  await page.getByRole("button", { name: "Sign in" }).click();
  await visible("change number 1");
  assert.equal(new URL(page.url()).pathname, "/ledger");
  // Opening a deep link directly, with a branch in the query.
  const p2 = await ctx.newPage();
  p2.setDefaultTimeout(LONG);
  await p2.goto(mock.url + "/ontology?branch=ontology%2Ffirst");
  await field(p2, "Dev token").fill("lea-token");
  await p2.getByRole("button", { name: "Sign in" }).click();
  await p2.getByText("+ type Company: A company").first().waitFor({ state: "visible" });
});
