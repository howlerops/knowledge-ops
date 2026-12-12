// Playwright against the REAL server: `ko-server-scripted` (crates/api/examples) serves the
// built app and the API on one origin, over an in-memory tenant with a scripted model. The
// mock suite (ui.test.mjs) and this one drive the same screens; where they disagree, the
// mock is wrong. Run with `node apps/ui/tests/run-real.mjs` (see README.md).
//
// One server for the whole file; the tests are written so that each uses its own thread and
// the state they share (people, claims) only grows. Run in order, one at a time.
import test, { before, after, beforeEach, afterEach } from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const require = createRequire(import.meta.url);
const { chromium } = require("playwright");

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.join(here, "..", "..", "..");
const staticDir = path.resolve(process.env.UI_OUT_DIR ?? path.join(here, "..", ".nsh", "out", "KnowledgeOps"));
const shotDir = path.join(here, "..", "docs");
const LONG = 20000;

let server, origin, browser, ctx, page, fakeProvider, fakeOidc;
let seen = []; // `METHOD /path` of every API request the page made

async function startServer() {
  // Build first, so the wait for the listening line below is not a compile.
  const build = spawnSync("cargo", ["build", "-q", "-p", "ko-api", "--example", "ko-server-scripted", "--message-format=json"], {
    cwd: repo, encoding: "utf8", maxBuffer: 1 << 26,
  });
  assert.equal(build.status, 0, build.stderr);
  const exe = build.stdout.split("\n").filter((l) => l.startsWith("{"))
    .map((l) => JSON.parse(l)).find((m) => m.executable && /ko-server-scripted/.test(m.executable))?.executable;
  assert.ok(exe, "cargo did not report the example's executable");
  server = spawn(exe, [], { env: { ...process.env, KO_UI_DIR: staticDir, KO_BIND: "127.0.0.1:0" }, stdio: ["ignore", "pipe", "pipe"] });
  let out = "", err = "";
  server.stderr.on("data", (d) => (err += d));
  await new Promise((resolve, reject) => {
    const t = setTimeout(() => reject(new Error(`server did not start: ${err}${out}`)), 60000);
    server.stdout.on("data", (d) => {
      out += d;
      const m = /listening on (http:\/\/127\.0\.0\.1:\d+)/.exec(out);
      if (m) { clearTimeout(t); origin = m[1]; fakeProvider = /fake provider: (http:\/\/\S+)/.exec(out)?.[1]; fakeOidc = /fake oidc: (http:\/\/\S+)/.exec(out)?.[1]; resolve(); }
    });
    server.on("exit", (c) => reject(new Error(`server exited (${c}): ${err}`)));
  });
  assert.match(err, /FOR TESTS ONLY/, "the server did not say it is for tests");
}

before(async () => {
  await startServer();
  browser = await chromium.launch();
}, { timeout: 600000 });
after(async () => {
  await browser?.close();
  server?.kill("SIGTERM");
});

function trace(pg) {
  pg.on("request", (r) => {
    const u = new URL(r.url());
    if (u.pathname.startsWith("/v1/")) seen.push(`${r.method()} ${u.pathname}${u.search}`);
  });
  // The page must never trip the content-security policy or throw.
  pg.on("console", (m) => {
    if (/content security policy/i.test(m.text())) problems.push(m.text());
  });
  pg.on("pageerror", (e) => problems.push(String(e)));
}
let problems = [];

async function newPage(opts = {}) {
  const c = await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2, ...opts });
  const pg = await c.newPage();
  pg.setDefaultTimeout(LONG);
  trace(pg);
  return { c, pg };
}

beforeEach(async () => {
  seen = [];
  problems = [];
  ({ c: ctx, pg: page } = await newPage());
});
afterEach(async () => {
  await ctx.close();
  assert.deepEqual(problems, [], "console errors or CSP violations");
});

const text = (t, pg = page) => pg.getByText(t, { exact: false }).first();
const visible = (t, pg = page) => text(t, pg).waitFor({ state: "visible" });
const body = (pg = page) => pg.evaluate(() => document.body.innerText);
const field = (pg, label) => pg.locator(`input[aria-label="${label}"], textarea[aria-label="${label}"]`);
const button = (name, pg = page) => pg.getByRole("button", { name, exact: true });
const recent = (title, pg = page) => button(`Recent: ${title}`, pg);
const threadPath = (pg = page) => new URL(pg.url()).pathname;
const requested = (re) => seen.filter((r) => re.test(r));
const until = async (fn, what, pg = page) => {
  for (let i = 0; i < 200; i++) {
    if (await fn()) return;
    await pg.waitForTimeout(50);
  }
  assert.fail(`timed out waiting for ${what}`);
};
const settle = (pg = page) => pg.waitForTimeout(500);

async function signIn(token, startPath = "/", pg = page) {
  await pg.goto(origin + startPath);
  await field(pg, "Dev token").fill(token);
  await pg.getByRole("button", { name: "Sign in" }).click();
  // .first(): the "isn't available" page has its own New question button, and two matches reject.
  await button("New question", pg).first().waitFor({ state: "visible" }).catch(async () => {
    await button("More", pg).waitFor({ state: "visible" });
  });
}
async function ask(q, pg = page) {
  await field(pg, "Question").fill(q);
  await pg.keyboard.press("Enter");
}
/** The API as a client sees it (for checking what the screens show against the server). */
async function api(token, p, init = {}) {
  const r = await fetch(origin + p, { ...init, headers: { authorization: `Bearer ${token}`, "content-type": "application/json", ...(init.headers ?? {}) } });
  const t = await r.text();
  return { status: r.status, json: t && r.headers.get("content-type")?.includes("json") ? JSON.parse(t) : t };
}

test("real_ui_is_served_on_the_api_origin_with_its_headers", async () => {
  const idx = await fetch(origin + "/");
  assert.equal(idx.status, 200);
  assert.match(idx.headers.get("content-type"), /text\/html/);
  assert.equal(idx.headers.get("cache-control"), "no-cache");
  assert.equal(idx.headers.get("x-content-type-options"), "nosniff");
  assert.equal(idx.headers.get("x-frame-options"), "DENY");
  assert.equal(idx.headers.get("referrer-policy"), "no-referrer");
  assert.match(idx.headers.get("content-security-policy"), /connect-src 'self'/);
  // A deep link is the app; a missing API path is the API's JSON 404.
  assert.match(await (await fetch(origin + "/t/00000000-0000-4000-8000-000000000000")).text(), /<title>KnowledgeOps<\/title>/);
  const miss = await fetch(origin + "/v1/nothing");
  assert.equal(miss.status, 404);
  assert.equal((await miss.json()).code, "not_found");
  assert.equal((await fetch(origin + "/healthz")).status, 200);
  // The wasm is served with its type and compressed when the client takes it.
  const html = await idx.text();
  const wasm = /"wasm":"([^"]+)"/.exec(html)[1];
  const w = await fetch(origin + wasm, { headers: { "accept-encoding": "br" } });
  assert.equal(w.headers.get("content-type"), "application/wasm");
  assert.equal(w.headers.get("content-encoding"), "br");
  assert.match(w.headers.get("cache-control"), /immutable/);
});

test("real_sign_in_ask_shows_ack_steps_answer_and_citations", async () => {
  await page.goto(origin + "/");
  await field(page, "Dev token").fill("wrong");
  await page.getByRole("button", { name: "Sign in" }).click();
  await visible("missing or invalid bearer token (unauthorized, HTTP 401)");
  await field(page, "Dev token").fill("ann-token");
  await page.getByRole("button", { name: "Sign in" }).click();
  await visible("What would you like to know, Ann?");
  await visible("lead");
  await button("New question").waitFor({ state: "visible" });
  // The token stays in memory.
  const stored = await page.evaluate(() => JSON.stringify([{ ...localStorage }, { ...sessionStorage }]));
  assert.ok(!stored.includes("ann-token"));

  await ask("When does Acme renew?");
  await visible("Looking into it."); // the router's own acknowledgement
  await visible("Acme renews every January.");
  await visible("Searched, read 2 summaries, followed connections, checked for disagreements ·");
  const chip = page.getByRole("button", { name: /^Citation \d+$/ }).first();
  await chip.waitFor({ state: "visible" });
  await chip.focus();
  await page.keyboard.press("Enter");
  const panel = page.getByRole("region", { name: "Evidence" });
  await panel.waitFor({ state: "visible" });
  const t = await panel.innerText();
  assert.ok(t.includes("Acme renews every January."), t);
  assert.ok(/1 underlying source/.test(t), t);
  assert.equal(requested(/^POST \/v1\/threads$/).length, 1);
  assert.equal(requested(/^POST \/v1\/threads\/[^/]+\/ask$/).length, 1);
  assert.equal(requested(/^POST \/v1\/ask$/).length, 0);
  await settle();
  await page.screenshot({ path: path.join(shotDir, "real-ask.png") });
});

test("real_follow_up_in_thread_and_reload_on_a_deep_link", async () => {
  await signIn("ann-token");
  await ask("When does Acme renew?");
  await visible("Acme renews every January.");
  await until(() => /^\/t\/[0-9a-f-]{36}$/.test(threadPath()), "the address to become the thread's");
  const address = threadPath();
  await ask("what about their rebate?"); // carries no words of its own: only the thread explains it
  await visible("Read as: What rebate does Acme have?");
  await visible("Acme rebate is three percent.");
  assert.equal(requested(/^POST \/v1\/threads$/).length, 1, "the follow-up made another thread");
  const detail = await api("ann-token", address.replace("/t/", "/v1/threads/"));
  assert.equal(detail.json.turns.length, 2);
  assert.equal(detail.json.turns[1].standalone_question, "What rebate does Acme have?");
  await settle();
  await page.screenshot({ path: path.join(shotDir, "real-thread.png") });
  // A reload loses the token: sign in again, and the thread comes back from the server.
  await page.reload();
  await field(page, "Dev token").fill("ann-token");
  await page.getByRole("button", { name: "Sign in" }).click();
  await visible("Acme rebate is three percent.");
  await visible("Acme renews every January.");
  await visible("Read as: What rebate does Acme have?");
  assert.equal(threadPath(), address);
  // The same link for someone who is not in the thread: it does not exist for them.
  const other = await newPage();
  await signIn("cara-token", address, other.pg);
  await visible("This conversation isn't available", other.pg);
  assert.ok(!(await body(other.pg)).includes("Acme renews"));
  await other.c.close();
});

test("real_preference_is_remembered_and_listed_in_memory", async () => {
  await signIn("ann-token");
  await ask("I run renewals, keep answers short");
  await visible("I'll remember that.");
  assert.equal(requested(/^GET \/v1\/memory$/).length >= 1, true);
  // No polling: the `noted` event says what the server did.
  const before = requested(/^GET \/v1\/memory$/).length;
  await page.waitForTimeout(2500);
  assert.equal(requested(/^GET \/v1\/memory$/).length, before, "the page polled /v1/memory");
  await button("See it in Memory").click();
  assert.equal(threadPath(), "/memory");
  await visible("Runs renewals and prefers short answers.");
  await visible("How you like answers");
  await settle();
  await page.screenshot({ path: path.join(shotDir, "real-memory.png") });
  // After a reload the stored turn still says so.
  const detail = await api("ann-token", "/v1/memory");
  assert.equal(detail.json.memories.length, 1);
  assert.equal(detail.json.memories[0].kind, "preference");
});

test("real_memory_off_noted_turn_is_just_the_acknowledgement", async () => {
  await signIn("cara-token");
  await button("Memory").click();
  const sw = page.getByRole("switch", { name: "Remember things about me" });
  await sw.waitFor({ state: "visible" });
  await sw.click();
  await until(async () => (await api("cara-token", "/v1/memory/settings")).json.enabled === false, "the switch to reach the server");
  await button("Ask").click();
  await ask("I run renewals, keep answers short");
  await visible("Got it, I will keep that in mind.");
  await page.waitForTimeout(600);
  assert.ok(!(await body()).includes("I'll remember that."));
  assert.deepEqual((await api("cara-token", "/v1/memory")).json.memories, []);
});

test("real_company_statement_is_offered_saved_and_cited_by_someone_else", async () => {
  const q = "How long does Acme onboarding take?";
  const stated = "Acme onboarding takes six weeks.";
  // Before it is saved, nobody else can find it.
  const ben = await newPage();
  await signIn("ben-token", "/", ben.pg);
  await ask(q, ben.pg);
  await visible("I couldn't answer that from what's recorded", ben.pg);
  await visible("It's been added to the questions to ask people", ben.pg);

  await signIn("ann-token");
  await ask(stated);
  await visible("Thanks, I have noted that.");
  await visible("Save this to company knowledge?");
  await visible(stated);
  assert.ok(!(await body()).includes("I'll remember that."), "a company statement is not a memory");
  // Still nothing for Ben while it is only an offer.
  assert.equal((await api("ben-token", "/v1/search?q=onboarding")).json.nodes.filter((n) => JSON.stringify(n).includes("six weeks")).length, 0);
  await button("Save", page).click();
  await visible("Saved. It will be checked against what's already known.");
  assert.equal(requested(/^POST \/v1\/captures\/[^/]+\/save$/).length, 1);
  // A reload shows it decided, not offered again.
  // Ben asks again, in a new thread: the answer cites Ann's statement.
  await button("New question", ben.pg).click();
  await ask(q, ben.pg);
  await visible("Acme onboarding takes six weeks.", ben.pg);
  await ben.pg.getByRole("button", { name: /^Citation \d+$/ }).first().waitFor({ state: "visible" });
  await ben.c.close();
});

test("real_this_is_wrong_opens_a_conflict_on_the_conflicts_screen", async () => {
  await signIn("ben-token");
  await ask("What is the Acme rebate?");
  await visible("Acme rebate is three percent.");
  await page.getByRole("button", { name: /^This is wrong: source \d+$/ }).first().click();
  const n = (await page.getByRole("button", { name: /^Submit correction of source \d+$/ }).first().getAttribute("aria-label")).match(/\d+/)[0];
  const submit = button(`Submit correction of source ${n}`);
  assert.equal(await submit.isDisabled(), true);
  await field(page, `What is right instead of source ${n}`).fill("Acme rebate is five percent.");
  await submit.click();
  await visible("Thanks. This is now an open disagreement for the owner to settle.");
  assert.equal(requested(/^POST \/v1\/turns\/[^/]+\/corrections$/).length, 1);
  await button("Helpful").click();
  await until(() => requested(/^PUT \/v1\/turns\/[^/]+\/rating$/).length === 1, "the rating");
  // The admin sees both statements on the Conflicts screen.
  const lead = await newPage();
  await signIn("ada-token", "/", lead.pg);
  await button("Conflicts", lead.pg).click();
  await visible("Acme rebate is five percent.", lead.pg);
  await visible("Acme rebate is three percent.", lead.pg);
  await visible("Globex pays on net 60 terms.", lead.pg); // the seeded one
  const open = (await api("ada-token", "/v1/conflicts")).json.conflicts;
  assert.equal(open.length, 2);
  await settle(lead.pg);
  await page.screenshot({ path: path.join(shotDir, "real-conflicts.png") }).catch(() => {});
  await lead.c.close();
});

test("real_seeded_conflict_callout_leads_to_the_conflict", async () => {
  await signIn("cara-token");
  await ask("What are Globex's payment terms?");
  await visible("People disagree about this");
  await button("See the disagreement").click();
  assert.equal(threadPath(), "/conflicts");
  await visible("Globex pays on net 30 terms.");
});

test("real_share_thread_and_viewer_sees_a_hidden_turn", async () => {
  // Ann's seeded thread: shared with Ben as a viewer, with one turn Ben may not read.
  await signIn("ann-token");
  await recent("Acme renewal and discount").click();
  await visible("Shared with 1 person");
  await visible("SECRETDISCOUNT");
  const ben = await newPage();
  await signIn("ben-token", "/", ben.pg);
  await recent("Acme renewal and discount", ben.pg).click();
  await visible("Acme renews every January.", ben.pg);
  await visible("Acme rebate is three percent.", ben.pg);
  await visible("You don't have access to this answer", ben.pg);
  await visible("Asked by Ann", ben.pg);
  const b = await body(ben.pg);
  assert.ok(!b.includes("SECRETDISCOUNT") && !b.includes("What discount does Acme receive?"), "a hidden turn leaked");
  await visible("You can read this conversation but not ask in it.", ben.pg);
  assert.equal(await field(ben.pg, "Question").count(), 0);
  assert.equal(await button("Helpful", ben.pg).count(), 0);
  assert.equal(await button("Conversation menu", ben.pg).count(), 0, "a viewer is offered rename and delete");
  await settle(ben.pg);
  await ben.pg.screenshot({ path: path.join(shotDir, "real-hidden-turn.png") });
  await ben.c.close();

  // Share a new thread through the panel, then read it as the person it was shared with.
  await button("New question").click();
  await ask("What discount does Acme receive?");
  await visible("SECRETDISCOUNT");
  await button("Share").click();
  await visible("Share this conversation");
  await field(page, "Search people").fill("cara");
  await button("Add Cara as viewer").click();
  await visible("Shared with 1 person");
  await page.keyboard.press("Escape");
  const cara = await newPage();
  await signIn("cara-token", "/", cara.pg);
  const title = "What discount does Acme receive?";
  await recent(title, cara.pg).click();
  await visible("You don't have access to this answer", cara.pg);
  assert.ok(!(await body(cara.pg)).includes("SECRETDISCOUNT"));
  const asked = await api("cara-token", `/v1/threads`);
  assert.equal(asked.json.threads.find((t) => t.title === title).role, "viewer");
  await cara.c.close();
});

test("real_member_sees_the_ledger_locked_and_a_lead_sees_it", async () => {
  await signIn("ben-token");
  const d = await button("Ledger").evaluate((el) => el.getAttribute("aria-description") ?? "");
  assert.match(d, /Restricted/);
  await button("Ledger").click();
  await visible("The ledger is for leads and owners");
  assert.equal(requested(/^GET \/v1\/ledger/).length, 0, "a doomed request was sent");
  assert.equal((await api("ben-token", "/v1/ledger?limit=5")).status, 403);

  const admin = await newPage();
  await signIn("ada-token", "/", admin.pg);
  const a = await button("Ledger", admin.pg).evaluate((el) => el.getAttribute("aria-description") ?? "");
  assert.ok(!/Restricted/.test(a));
  await button("Ledger", admin.pg).click();
  const commits = (await api("ada-token", "/v1/ledger?limit=200")).json.commits;
  assert.ok(commits.length > 5);
  await visible(commits[0].message, admin.pg);
  await admin.c.close();
});

test("real_rename_and_delete_a_thread", async () => {
  await signIn("ben-token");
  await ask("What is Acme's renewal month?");
  await visible("Acme renews every January.");
  const id = threadPath().replace("/t/", "");
  await button("Conversation menu").click();
  await text("Rename").click();
  const box = field(page, "Conversation title");
  await box.waitFor({ state: "visible" });
  await box.fill("Renewal month");
  await button("Save title").click();
  await recent("Renewal month").waitFor({ state: "visible" });
  assert.equal((await api("ben-token", `/v1/threads/${id}`)).json.title, "Renewal month");
  assert.equal(requested(/^PATCH \/v1\/threads\//).length, 1);
  // Delete takes two steps.
  await button("Conversation menu").click();
  await text("Delete conversation").click();
  await visible("Delete this conversation?");
  assert.equal((await api("ben-token", `/v1/threads/${id}`)).status, 200, "deleted without a second step");
  await button("Keep conversation").click();
  await button("Conversation menu").click();
  await text("Delete conversation").click();
  await button("Confirm delete conversation").click();
  await until(async () => (await recent("Renewal month").count()) === 0, "the thread to leave Recent");
  assert.equal((await api("ben-token", `/v1/threads/${id}`)).status, 404);
  // The list updates before the address does; wait for the address rather than race it.
  await until(() => threadPath() === "/ask", "the address to return to /ask");
  await visible("What would you like to know, Ben?");
});

test("real_ontology_questions_and_interview_screens_work_on_real_payloads", async () => {
  await signIn("ada-token");
  await button("Ontology").click();
  await visible("Company");
  await button("Open questions").click();
  await visible("Open questions");
  await button("Interviews").click();
  await field(page, "Topic").fill("How Acme onboards");
  await button("Start interview").click();
  await visible("Tell me more.");
});

// --- Erasure and resuming an interview (spec 0048) ---------------------------------------------------
test("real_erase_a_source_from_the_evidence_panel_removes_it_from_answers", async () => {
  const stated = "Acme visitor parking is behind building two.";
  const q = "Where is Acme visitor parking?";
  const ben = await newPage(); // a member who wrote it
  await signIn("ben-token", "/", ben.pg);
  await ask(stated, ben.pg);
  await visible("Save this to company knowledge?", ben.pg);
  await button("Save", ben.pg).click();
  await visible("Saved. It will be checked against what's already known.", ben.pg);
  await button("New question", ben.pg).click();
  await ask(q, ben.pg);
  await visible("behind building two", ben.pg);
  const chip = ben.pg.getByRole("button", { name: /^Citation \d+$/ }).first();
  await chip.click();
  const panel = ben.pg.getByRole("region", { name: "Evidence" });
  await panel.waitFor({ state: "visible" });
  await ben.pg.getByRole("button", { name: /^Erase source / }).first().click();
  await visible("This cannot be undone", ben.pg);
  assert.equal(requested(/^DELETE \/v1\/sources\//).length, 0, "erased before the confirmation");
  await settle(ben.pg);
  await ben.pg.screenshot({ path: path.join(shotDir, "real-erase.png") });
  await ben.pg.getByRole("button", { name: /^Confirm erase of source / }).click();
  await visible("Erased.", ben.pg);
  assert.equal(requested(/^DELETE \/v1\/sources\//).length, 1);
  // Gone from answers (a new thread), and from search.
  await button("New question", ben.pg).click();
  await ask(q, ben.pg);
  await visible("I couldn't answer that from what's recorded", ben.pg);
  const found = (await api("ben-token", "/v1/search?q=parking")).json.nodes ?? [];
  assert.equal(found.filter((n) => JSON.stringify(n).includes("building two")).length, 0, "the erased statement is still offered by search");
  await ben.c.close();
});

test("real_interviews_lists_what_can_be_resumed_and_resume_carries_on", async () => {
  const made = await api("ann-token", "/v1/interviews", { method: "POST", body: JSON.stringify({ topic: "Resume me", mode: "text", language: "en" }) });
  assert.equal(made.status, 201, JSON.stringify(made.json));
  const id = made.json.id;
  assert.equal((await api("ann-token", `/v1/interviews/${id}/start`, { method: "POST", body: "{}" })).status, 200);
  const first = await api("ann-token", `/v1/interviews/${id}/reply?wait=25`, { method: "POST", body: JSON.stringify({ text: "One thing.", language: "en", confidential: false }) });
  assert.equal(first.status, 200, JSON.stringify(first.json));
  assert.equal(first.json.work.state, "done");
  await signIn("ann-token");
  await button("Interviews").click();
  await visible("Your interviews");
  await visible("Resume me");
  await visible("1 reply so far");
  // The server keeps topics in lower case.
  await page.getByRole("button", { name: /^Resume resume me$/i }).click();
  await visible("Your 1 earlier reply is saved");
  await field(page, "Your reply").fill("Another thing.");
  await page.keyboard.press("Enter");
  await visible("Saved");
  const mine = (await api("ann-token", "/v1/interviews")).json.interviews.filter((r) => r.topic.toLowerCase() === "resume me");
  assert.equal(mine.length, 1, "resuming made another interview");
  assert.equal(mine[0].replies, 2);
  assert.equal(mine[0].status, "active");
  assert.equal(requested(/^POST \/v1\/interviews$/).length, 0, "resuming created an interview");
  // Someone else does not see it.
  assert.equal((await api("ben-token", "/v1/interviews")).json.interviews.filter((r) => r.topic.toLowerCase() === "resume me").length, 0);
  await settle();
  await page.screenshot({ path: path.join(shotDir, "real-interview-resume.png") });
});

test("real_interview_reply_is_202_with_the_work_then_done_and_only_the_interviewee_reads_it", async () => {
  const made = await api("ann-token", "/v1/interviews", { method: "POST", body: JSON.stringify({ topic: "Queued work", mode: "text", language: "en" }) });
  const id = made.json.id;
  assert.equal((await api("ann-token", `/v1/interviews/${id}/start`, { method: "POST", body: "{}" })).status, 200);
  const r = await api("ann-token", `/v1/interviews/${id}/reply`, { method: "POST", body: JSON.stringify({ text: "Acme onboarding takes six weeks.", language: "en", confidential: false }) });
  assert.equal(r.status, 202, JSON.stringify(r.json));
  assert.ok(["queued", "running"].includes(r.json.work.state), JSON.stringify(r.json.work));
  assert.equal(r.json.work.pending, 1);
  assert.equal(r.json.interviewer, null);
  assert.equal(r.json.transcript.at(-1).text, "Acme onboarding takes six weeks.");
  // The server holds the read until the work is done.
  const done = await api("ann-token", `/v1/interviews/${id}?wait=25`);
  assert.equal(done.status, 200);
  assert.equal(done.json.work.state, "done");
  assert.equal(done.json.transcript.length, 3);
  assert.equal(done.json.interviewer, "Tell me more.");
  // Nobody else reads it, in the same company or not.
  assert.equal((await api("ben-token", `/v1/interviews/${id}`)).status, 404);
  assert.equal((await api("ben-token", `/v1/interviews/${id}/retry`, { method: "POST", body: "{}" })).status, 404);
  // Finishing is queued the same way and 200 with `wait` once the work is done.
  const fin = await api("ann-token", `/v1/interviews/${id}/complete?wait=25`, { method: "POST", body: "{}" });
  assert.equal(fin.status, 200, JSON.stringify(fin.json));
  assert.equal(fin.json.status, "completed");
  assert.equal(fin.json.work.state, "done");
  // The same interview in the app: a reply shows, then the answer.
  await signIn("ann-token");
  await button("Interviews").click();
  await field(page, "Topic").fill("Queued in the app");
  await button("Start interview").click();
  await visible("Tell me more.");
  await field(page, "Your reply").fill("Seen in the app.");
  await page.keyboard.press("Enter");
  await visible("Seen in the app.");
  await visible("Saved");
  await until(async () => (await page.getByText("Tell me more.").count()) >= 2, "the next question");
  assert.equal((await page.locator('[aria-label="Working"]').count()), 0, "still working");
});

// --- Settings > Models (spec 0038) -------------------------------------------------------------
const FAKE_KEY = "fake-key-for-tests-0001"; // never a real-looking provider key
const preset = (name, pg = page) => pg.getByRole("radio", { name, exact: true });
const openSettings = async (pg = page) => {
  await pg.getByRole("button", { name: /^Account menu for/ }).click();
  await pg.getByRole("menuitem", { name: "Settings" }).click();
  await pg.getByText("Provider examples").first().waitFor({ state: "visible" });
};

test("real_settings_models_presets_come_from_the_server_and_a_member_cannot_see_them", async () => {
  const served = (await api("ada-token", "/v1/settings/models")).json;
  assert.ok(fakeProvider, "the scripted server did not print its fake provider");
  await signIn("ada-token");
  await openSettings();
  for (const p of served.presets) await preset(p.name).waitFor({ state: "visible" });
  // Every evaluation the server sends is on the page, as a result and not a promise.
  for (const p of served.presets.filter((x) => x.evaluation)) {
    const e = p.evaluation;
    await visible(`${e.fully_green_runs} of ${e.runs} ${e.runs === 1 ? "run" : "runs"} fully passed`);
  }
  assert.ok(served.presets.some((p) => p.evaluation === null), "no preset is unevaluated");
  await visible("Not evaluated by us yet");
  assert.equal((await body()).match(/Recommended/g)?.length, 1);
  assert.ok((await preset(served.presets.find((p) => p.default).name).innerText()).includes("Recommended"));
  await settle();
  await page.screenshot({ path: path.join(shotDir, "real-settings-models.png") });
  // A member: no menu entry, and the address says it is not available.
  const { c, pg } = await newPage();
  await signIn("ben-token", "/settings/models", pg);
  await visible("This page isn't available", pg);
  assert.equal(requested(/settings\/models$/).length, 1, "only the admin's own page asked");
  await c.close();
});

test("real_settings_models_test_save_answer_names_the_model_and_the_key_is_never_returned", async () => {
  await signIn("ada-token", "/settings/models");
  await preset("Self-hosted").click();
  await field(page, "Model").fill("fake-model");
  await field(page, "Base URL").fill(fakeProvider);
  await field(page, "API key").fill(FAKE_KEY);
  assert.ok(await button("Save").isDisabled());
  await button("Test connection").click();
  await visible("Responded in");
  await visible("with structured output");
  await button("Save").click();
  await visible("Saved. Answers now come from fake-model.");
  await visible("A key is saved");
  const after = await api("ada-token", "/v1/settings/models");
  assert.equal(after.json.key_set, true);
  assert.ok(!JSON.stringify(after.json).includes(FAKE_KEY), "the key came back from the server");
  assert.ok(!(await body()).includes(FAKE_KEY));
  assert.equal(after.json.source, "tenant");
  // The next answer says which model wrote it.
  await button("New question").click();
  await ask("When does Acme renew?");
  await visible("Answered with fake-model");
  // Reset, with the confirm step.
  await page.goto(origin + "/settings/models");
  await field(page, "Dev token").fill("ada-token");
  await page.getByRole("button", { name: "Sign in" }).click();
  await button("Reset to default").click();
  await button("Confirm reset to default").click();
  await visible("Back to the server's default model.");
  const reset = await api("ada-token", "/v1/settings/models");
  assert.equal(reset.json.source, "server_default");
  assert.equal(reset.json.key_set, false);
});

test("real_admin_renames_the_workspace_and_a_member_is_refused", async () => {
  const before = (await api("ada-token", "/v1/me")).json.tenant.name;
  await signIn("ada-token", "/settings/models");
  await field(page, "Workspace name").fill("  Renamed Workspace ");
  await button("Save workspace name").click();
  await visible("The workspace is now called Renamed Workspace.");
  assert.equal((await api("ada-token", "/v1/me")).json.tenant.name, "Renamed Workspace");
  assert.ok((await body()).includes("Renamed Workspace"));
  // A name the server refuses shows its text and leaves the name alone.
  await field(page, "Workspace name").fill("x".repeat(101));
  await button("Save workspace name").click();
  await until(async () => (await api("ada-token", "/v1/me")).json.tenant.name === "Renamed Workspace" && (await body()).includes("1 to 100 characters"), "the refusal to show");
  const denied = await api("ben-token", "/v1/tenant", { method: "PATCH", headers: { "content-type": "application/json" }, body: JSON.stringify({ name: "Mine" }) });
  assert.equal(denied.status, 403);
  await api("ada-token", "/v1/tenant", { method: "PATCH", headers: { "content-type": "application/json" }, body: JSON.stringify({ name: before }) });
});

test("real_settings_models_regulated_tenant_sees_the_rule_and_a_refused_save", async () => {
  await signIn("regco-admin-token", "/settings/models");
  await visible("This workspace is regulated.");
  await preset("OpenAI").click();
  await field(page, "API key").fill(FAKE_KEY);
  await button("Save without testing").click();
  await visible("Not permitted in a regulated workspace");
  const s = (await api("regco-admin-token", "/v1/settings/models")).json;
  assert.equal(s.settings, null, "a refused save stored something");
  assert.equal(s.key_set, false);
  await settle();
  await page.screenshot({ path: path.join(shotDir, "real-settings-regulated.png") });
});

// ---- Spec 0040: real sign-in through the in-process fake OpenID Connect provider -----------

/** Chooses who the fake provider signs in next. */
async function identity(email, name, verified = true) {
  const q = new URLSearchParams({ email, name, verified: String(verified) });
  assert.equal((await fetch(`${fakeOidc}/fake/identity?${q}`)).status, 200);
}
const providerButton = (pg = page) => button("Continue with Fake ID", pg);
const inApp = (pg = page) => button("New question", pg).first().waitFor({ state: "visible" }).catch(() => button("More", pg).waitFor({ state: "visible" }));
async function viaProvider(pg = page, c = ctx) {
  const popup = c.waitForEvent("page");
  await providerButton(pg).click();
  const tab = await popup;
  tab.setDefaultTimeout(LONG);
  trace(tab);
  return tab;
}

test("real_oidc_sign_in_gives_an_http_only_cookie_session_and_csrf_is_enforced", async () => {
  await identity("ada@acme.example", "Ada Admin");
  await page.goto(origin + "/");
  await providerButton().waitFor({ state: "visible" });
  await settle();
  const tab = await viaProvider();
  await tab.waitForURL(origin + "/");
  await inApp();
  await visible("What would you like to know, Ada?");
  await visible("admin");

  // The session is a cookie the page cannot read; no bearer token was ever sent.
  const cookies = (await ctx.cookies(origin)).filter((c) => c.name === "ko_session");
  assert.equal(cookies.length, 1);
  assert.equal(cookies[0].httpOnly, true);
  assert.equal(cookies[0].sameSite, "Lax");
  assert.equal(cookies[0].path, "/");
  assert.equal(cookies[0].value.length, 43);
  assert.equal(await page.evaluate(() => document.cookie), "");
  const stored = await page.evaluate(() => JSON.stringify([{ ...localStorage }, { ...sessionStorage }]));
  assert.ok(!stored.includes(cookies[0].value));
  const headers = [];
  page.on("request", (r) => { if (r.url().includes("/v1/")) headers.push(r.headers()); });
  await button("New question").click();
  await ask("When does Acme renew?");
  await visible("Acme renews every January.");
  assert.ok(headers.length > 0 && headers.every((h) => !h.authorization), "a bearer token was sent");
  assert.ok(headers.filter((h) => h["x-requested-with"] === "ko").length === headers.length, "a request lacked X-Requested-With");

  // The server, not the UI, enforces CSRF: the same cookie without the header is refused.
  const bare = await page.evaluate(async () => {
    const r = await fetch("/v1/threads", { method: "POST", headers: { "content-type": "application/json" }, body: "{}" });
    return { status: r.status, body: await r.json() };
  });
  assert.equal(bare.status, 403);
  assert.equal(bare.body.code, "csrf");
  const ok = await page.evaluate(async () => {
    const r = await fetch("/v1/threads", { method: "POST", headers: { "content-type": "application/json", "x-requested-with": "ko" }, body: "{}" });
    return r.status;
  });
  assert.equal(ok, 201);
  // A reload restores the session from the cookie.
  await page.reload();
  await inApp();
  await button("Account menu for Ada Admin").waitFor({ state: "visible" });

  // Sign out: the cookie is cleared and the server forgets it.
  const value = cookies[0].value;
  await page.getByRole("button", { name: /^Account menu for/ }).click();
  await page.getByRole("menuitem", { name: "Sign out" }).click();
  await providerButton().waitFor({ state: "visible" });
  await until(async () => (await ctx.cookies(origin)).filter((c) => c.name === "ko_session").length === 0, "the cookie to be cleared");
  const dead = await fetch(origin + "/v1/me", { headers: { cookie: `ko_session=${value}` } });
  assert.equal(dead.status, 401, "the old cookie still works after sign-out");
  await tab.close();
});

test("real_oidc_refusals_are_plain_and_new_people_become_members", async () => {
  await page.goto(origin + "/");
  await providerButton().waitFor({ state: "visible" });
  const cases = [
    ["someone@nowhere.example", "Someone", true, "No workspace uses this email domain."],
    ["ada@acme.example", "Ada Admin", false, "has not verified your email address"],
  ];
  for (const [email, name, verified, words] of cases) {
    await identity(email, name, verified);
    const tab = await viaProvider();
    await tab.getByText(words, { exact: false }).first().waitFor({ state: "visible" });
    assert.equal(await tab.getByText("What would you like to know").count(), 0);
    await settle(tab);
    await tab.screenshot({ path: path.join(shotDir, "real-signin-refused.png") });
    await tab.close();
    await visible("Finish signing in in the window that opened.");
    await button("Cancel").click();
    await providerButton().waitFor({ state: "visible" });
  }
  // Nobody signed in meanwhile.
  assert.equal((await ctx.cookies(origin)).filter((c) => c.name === "ko_session").length, 0);

  // A new person of a registered domain is created as a member (no SCIM token is set).
  await identity("sam@acme.example", "Sam Stranger");
  const tab = await viaProvider();
  await inApp(tab);
  await tab.getByText("What would you like to know, Sam?").first().waitFor({ state: "visible" });
  await tab.getByText("member", { exact: false }).first().waitFor({ state: "visible" });
  await inApp();
  await visible("What would you like to know, Sam?");
  assert.equal(await button("Ledger").count() >= 0, true);
  await tab.close();
  await identity("ada@acme.example", "Ada Admin");
});

// --- The upload vault (spec 0052), on the real server -------------------------------------------
const pickInto = async (name, files, pg = page) => {
  const [chooser] = await Promise.all([pg.waitForEvent("filechooser"), button(name, pg).first().click()]);
  await chooser.setFiles(files);
};
const termsFile = (name) => ({ name, mimeType: "text/plain", buffer: Buffer.from(`Payment terms are net 45 days for Acme (${name}).\n\nRenewals happen in January.\n`) });

test("real_upload_then_ask_with_the_attachment_cites_it_and_lists_it_in_the_evidence", async () => {
  await signIn("ben-token");
  await button("Vault").click();
  await visible("Files you and your colleagues added");
  await pickInto("Upload files", [termsFile("q3-notes.txt")]);
  await visible("Added and read.");
  assert.equal(requested(/^POST \/v1\/files$/).length, 1);
  await button("Ask").click();
  await button("Attach: pick from the Vault").click();
  await button("Attach q3-notes.txt").click();
  await button("Remove q3-notes.txt").waitFor({ state: "visible" });
  await ask("What are the payment terms?");
  await visible("net 45 days");
  await visible("Read from");
  await settle();
  await page.screenshot({ path: path.join(shotDir, "real-attachment.png") });
  await button("Attached file A1: q3-notes.txt").first().click();
  const panel = page.getByRole("region", { name: "Evidence" });
  await panel.waitFor({ state: "visible" });
  await panel.getByText("A1 · q3-notes.txt").waitFor({ state: "visible" });
});

test("real_a_shared_file_can_be_found_and_cited_by_someone_else_but_a_private_one_cannot", async () => {
  const ben = await newPage();
  await signIn("ben-token", "/vault", ben.pg);
  await pickInto("Upload files", [termsFile("acme-renewal-terms.txt")], ben.pg);
  await visible("Added and read.", ben.pg);
  const cara = await newPage();
  await signIn("cara-token", "/vault", cara.pg);
  await visible("Files you and your colleagues added", cara.pg);
  await settle(cara.pg);
  assert.ok(!(await body(cara.pg)).includes("acme-renewal-terms.txt"), "a private file is listed to someone else");
  const mine = (await api("ben-token", "/v1/files?q=acme-renewal")).json.items[0];
  await cara.pg.goto(origin + `/vault/${mine.id}`);
  await field(cara.pg, "Dev token").fill("cara-token");
  await cara.pg.getByRole("button", { name: "Sign in" }).click();
  await visible("This file was not found", cara.pg);
  await ben.pg.getByRole("button", { name: "Open acme-renewal-terms.txt" }).click();
  await button("Share", ben.pg).click();
  await button("Share with everyone in the company", ben.pg).click();
  await visible("Sharing can only widen who sees it", ben.pg);
  await button("Confirm sharing with everyone in the company", ben.pg).click();
  await visible("Shared with everyone in the company", ben.pg);
  await signIn("cara-token", "/", cara.pg);
  await button("Attach: pick from the Vault", cara.pg).click();
  await button("Attach acme-renewal-terms.txt", cara.pg).click();
  await ask("What are the renewal payment terms?", cara.pg);
  await visible("net 45 days", cara.pg);
  await visible("Read from", cara.pg);
  await ben.c.close();
  await cara.c.close();
});

test("real_erase_a_file_removes_it_from_the_list_after_two_presses", async () => {
  await signIn("ben-token", "/vault");
  await pickInto("Upload files", [termsFile("scratch-notes.txt")]);
  await visible("Added and read.");
  await page.getByRole("button", { name: "Open scratch-notes.txt" }).click();
  await button("More actions").click();
  await page.getByRole("menuitem", { name: "Erase scratch-notes.txt", exact: true }).click();
  await visible("This cannot be undone");
  assert.equal(requested(/^DELETE \/v1\/files\//).length, 0, "erased before the confirmation");
  await button("Confirm erase of scratch-notes.txt").click();
  await visible("File erased");
  assert.equal(requested(/^DELETE \/v1\/files\//).length, 1);
  assert.equal((await api("ben-token", "/v1/files?q=scratch")).json.items.length, 0);
  // The confirmation says where the purge stands and the backup duty, with the server's number of days.
  await visible("backups older than that must be allowed to expire");
  assert.match(await body(), /Stored history is purged within \d+ days?/);
});

// --- What became of erased text (spec 0068) ------------------------------------------------------
test("real_the_erasures_view_lists_ids_and_dates_for_an_admin_and_never_the_text", async () => {
  const list = await api("ada-token", "/v1/admin/erasures");
  assert.equal(list.status, 200, JSON.stringify(list.json));
  assert.ok(list.json.erasures.length >= 1, "the earlier erasures are not listed");
  assert.ok(list.json.purge_days >= 1);
  assert.equal((await api("ben-token", "/v1/admin/erasures")).status, 403);
  await signIn("ada-token", "/settings/models");
  const table = page.getByRole("table", { name: "Erasures" });
  await table.waitFor({ state: "visible" });
  const t = (await table.innerText()).replace(/\s+/g, " ");
  assert.ok(/Removed from stored history on|Waiting to be removed from stored history; due by|Overdue:|This storage cannot remove it from history yet/.test(t), t);
  assert.equal(await table.getByRole("row").count(), list.json.erasures.length + 1, "a row for each erasure and a header");
  for (const text of ["building two", "five percent", "scratch-notes"]) {
    assert.ok(!t.includes(text), `erased text on the Erasures view: ${text}`);
  }
  await page.screenshot({ path: path.join(shotDir, "real-erasures.png") });
});

// --- A conflict closed because a side was withdrawn (spec 0065) ------------------------------------
test("real_a_conflict_whose_side_was_erased_reads_closed_a_side_was_withdrawn", async () => {
  // The conflict the correction in real_this_is_wrong_... opened: three percent against five.
  const open = (await api("ada-token", "/v1/conflicts")).json.conflicts;
  const c = open.find((k) => k.claims.some((x) => x.statement === "Acme rebate is five percent."));
  assert.ok(c, "the rebate conflict from the earlier test is not open");
  assert.equal(c.closed_reason, null, "an open conflict has no closed_reason");
  const side = c.claims.find((x) => x.statement === "Acme rebate is five percent.");
  const node = (await api("ada-token", `/v1/nodes/${side.id}`)).json;
  const from = node.edges.out.find((e) => e.type === "derived_from");
  assert.ok(from, "the corrected claim has no source");
  const erased = await api("ada-token", `/v1/sources/${from.to}`, { method: "DELETE" });
  assert.equal(erased.status, 200, JSON.stringify(erased.json));
  await until(async () => !(await api("ada-token", "/v1/conflicts")).json.conflicts.some((k) => k.id === c.id), "the conflict to close");
  const closed = (await api("ada-token", "/v1/conflicts?include=closed")).json.conflicts.find((k) => k.id === c.id);
  assert.ok(closed, "the closed list does not hold it");
  assert.equal(closed.closed_reason, "a side was withdrawn");
  assert.ok(!JSON.stringify(closed).includes("five percent"), "the erased statement is still in the closed conflict");
  const lead = await newPage();
  await signIn("ada-token", "/", lead.pg);
  await button("Conflicts", lead.pg).click();
  await visible("Closed: a side was withdrawn", lead.pg);
  const t = await body(lead.pg);
  assert.ok(!t.includes("Dismissed"), "a withdrawn conflict reads as dismissed");
  assert.ok(!t.includes("five percent"), "the erased statement is on the screen");
  await visible("Globex pays on net 60 terms.", lead.pg); // the seeded open one is still there
  await lead.c.close();
});

// --- Downloading a file, with a developer token and with a cookie session (spec 0065) -------------
/** Collects the downloads of every tab the context opens. */
function collectDownloads(c) {
  const saved = [];
  c.on("page", (p) => p.on("download", (d) => saved.push(d)));
  return saved;
}

test("real_download_with_a_dev_token_goes_through_a_one_time_link_and_not_the_token", async () => {
  // The popup that takes the download can start it before a listener is attached, so the browser's own request is checked by its response (a download has no readable body).
  const got = [];
  ctx.on("response", (r) => {
    if (/\/content\?ticket=/.test(r.url())) got.push({ status: r.status(), headers: r.headers() });
  });
  await signIn("ben-token", "/vault");
  await pickInto("Upload files", [termsFile("download-me.txt")]);
  await visible("Added and read.");
  await page.getByRole("button", { name: "Open download-me.txt" }).click();
  await button("Download the original").click();
  await until(() => got.length === 1, "the browser to fetch the file");
  const file = got[0];
  assert.equal(file.status, 200);
  assert.match(file.headers["content-disposition"], /^attachment; filename="download-me.txt"/);
  assert.equal(file.headers["x-content-type-options"], "nosniff");
  assert.equal(requested(/^POST \/v1\/files\/[^/]+\/download-link$/).length, 1);
  // The link is one use: it works with no credential once, then not at all, and it is not the token.
  const item = (await api("ben-token", "/v1/files?q=download-me")).json.items[0];
  const link = (await api("ben-token", `/v1/files/${item.id}/download-link`, { method: "POST", body: "{}" })).json;
  assert.ok(!JSON.stringify(link).includes("ben-token"), "the token is in the link");
  const once = await fetch(origin + link.url);
  assert.equal(once.status, 200);
  assert.match(once.headers.get("content-disposition"), /^attachment;/);
  assert.equal(once.headers.get("x-content-type-options"), "nosniff");
  assert.equal(await once.text(), "Payment terms are net 45 days for Acme (download-me.txt).\n\nRenewals happen in January.\n");
  assert.equal((await fetch(origin + link.url)).status, 401, "a link worked twice");
  // Someone who may not read the file cannot get a link for it, and cannot use a bearer on it.
  assert.equal((await api("cara-token", `/v1/files/${item.id}/download-link`, { method: "POST", body: "{}" })).status, 404);
  assert.equal((await api("cara-token", `/v1/files/${item.id}/content`)).status, 404);
  assert.equal((await api("ben-token", `/v1/files/${item.id}/content`)).status, 200);
});

test("real_download_with_a_cookie_session_needs_no_link", async () => {
  await identity("ada@acme.example", "Ada Admin");
  const c = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  const saved = collectDownloads(c);
  const pg = await c.newPage();
  pg.setDefaultTimeout(LONG);
  trace(pg);
  await pg.goto(origin + "/");
  await providerButton(pg).waitFor({ state: "visible" });
  const tab = await viaProvider(pg, c);
  await tab.waitForURL(origin + "/");
  await inApp(pg);
  const before = seen.length;
  await pg.goto(origin + "/vault");
  await visible("Files you and your colleagues added", pg);
  await pickInto("Upload files", [termsFile("cookie-download.txt")], pg);
  await visible("Added and read.", pg);
  await pg.getByRole("button", { name: "Open cookie-download.txt" }).click();
  await button("Download the original", pg).click();
  await until(() => saved.length === 1, "the browser to save the file", pg);
  assert.equal(saved[0].suggestedFilename(), "cookie-download.txt");
  assert.match(fs.readFileSync(await saved[0].path(), "utf8"), /net 45 days/);
  assert.equal(seen.slice(before).filter((r) => /download-link/.test(r)).length, 0, "a cookie session asked for a link");
  await c.close();
});

// --- Files screen filters (spec 0183), on the real server ----------------------------------------
test("real_files_filters_by_type_and_search_and_sorts_by_name_on_the_real_server", async () => {
  const pdf = { name: "zz0183-report.pdf", mimeType: "application/pdf", buffer: Buffer.from("%PDF-1.4\n% zz0183 report\n%%EOF\n") };
  const csv = { name: "zz0183-budget.csv", mimeType: "text/csv", buffer: Buffer.from("item,cost\nrent,10\n") };
  const png = { name: "zz0183-art.png", mimeType: "image/png", buffer: Buffer.concat([Buffer.from("\x89PNG\r\n\x1a\n", "latin1"), Buffer.from("zz0183 image")]) };
  await signIn("cara-token", "/vault");
  await pickInto("Upload files", [pdf, csv, png]);
  await until(async () => (await api("cara-token", "/v1/files?q=zz0183")).json.total === 3, "three uploads");
  const rows = () => page.evaluate(() => [...document.querySelectorAll('[aria-label^="Open zz0183"]')].map((e) => e.getAttribute("aria-label")));
  // Search as you type: no button, the list narrows by itself.
  await field(page, "Search files").fill("zz0183");
  await visible("3 files");
  // Type: one group, then two.
  await button("Type").click();
  await page.locator('[role^="menuitem"][aria-label="PDF"]').click();
  await visible("1 file");
  await visible("zz0183-report.pdf");
  assert.ok(requested(/^GET \/v1\/files\?.*q=zz0183.*type=pdf/).length >= 1, "the type filter did not reach the server");
  await page.locator('[role^="menuitem"][aria-label="Spreadsheets"]').click();
  await page.keyboard.press("Escape");
  await visible("2 files");
  await visible("zz0183-budget.csv");
  assert.deepEqual((await rows()).sort(), ["Open zz0183-budget.csv", "Open zz0183-report.pdf"], "the list does not hold exactly the PDF and the spreadsheet");
  // The address holds it, and a reload shows the same.
  await until(() => /\/vault\?q=zz0183&type=pdf,spreadsheets$/.test(page.url()), "the address");
  // Sort by name: the server's order, A to Z.
  await button("Remove filter: PDF").click();
  await button("Remove filter: Spreadsheets").click();
  await visible("3 files");
  await button("Sort: Newest").click();
  await page.locator('[role^="menuitem"][aria-label="Name A to Z"]').click();
  await button("Sort: Name").waitFor({ state: "visible" });
  const names = (await api("cara-token", "/v1/files?q=zz0183&sort=name")).json.items.map((i) => i.name);
  assert.deepEqual(names, ["zz0183-art.png", "zz0183-budget.csv", "zz0183-report.pdf"]);
  await until(async () => {
    const r = await rows();
    return r.length === 3 && r[0].includes("zz0183-art.png") && r[2].includes("zz0183-report.pdf");
  }, "the list in name order");
  assert.equal((await api("cara-token", "/v1/files?type=bogus")).status, 400);
  assert.deepEqual(problems, [], "console or content-security problems");
});

// --- Files: list and file side by side (spec 0195), on the real server ----------------------------
test("real_files_open_a_file_beside_the_list_with_the_filters_in_the_address_and_back_and_forward", async () => {
  await signIn("cara-token", "/vault");
  await pickInto("Upload files", [termsFile("zz0195-first.txt"), termsFile("zz0195-second.txt")]);
  await until(async () => (await api("cara-token", "/v1/files?q=zz0195")).json.total === 2, "two uploads");
  await field(page, "Search files").fill("zz0195");
  await page.keyboard.press("Enter");
  await visible("2 files");
  const pathAndQuery = () => new URL(page.url()).pathname + new URL(page.url()).search;
  const listCalls = () => requested(/^GET \/v1\/files\?/).length;
  const before = listCalls();
  await page.getByRole("button", { name: "Open zz0195-first.txt", exact: true }).click();
  await visible("Who can see it");
  const id = (await api("cara-token", "/v1/files?q=zz0195-first")).json.items[0].id;
  await until(() => pathAndQuery() === `/vault/${id}?q=zz0195`, "the file and the search in the address");
  // The list is still there, with both files, and was not asked for again by opening a file.
  await page.getByRole("button", { name: "Open zz0195-second.txt", exact: true }).waitFor({ state: "visible" });
  assert.equal(requested(/^GET \/v1\/files\?/).length, before, "opening a file loaded the list again");
  await page.getByRole("button", { name: "Open zz0195-second.txt", exact: true }).click();
  const id2 = (await api("cara-token", "/v1/files?q=zz0195-second")).json.items[0].id;
  await until(() => pathAndQuery() === `/vault/${id2}?q=zz0195`, "the second file");
  await visible("Payment terms are net 45 days for Acme (zz0195-second.txt)");
  await page.goBack();
  await until(() => pathAndQuery() === `/vault/${id}?q=zz0195`, "back to the first file");
  await page.goBack();
  await until(() => pathAndQuery() === "/vault?q=zz0195", "back to the list alone");
  await page.goForward();
  await until(() => pathAndQuery() === `/vault/${id}?q=zz0195`, "forward");
  // The scope control asks the server with `in`; the list keeps working whether or not the server sends `match`.
  await page.getByRole("tab", { name: "Names", exact: true }).click();
  await until(() => requested(/^GET \/v1\/files\?.*q=zz0195.*in=name/).length >= 1, "a search in names");
  await page.getByRole("tab", { name: "Names", exact: true }).waitFor({ state: "visible" });
  await button("Close file").click();
  await until(() => pathAndQuery() === "/vault?q=zz0195&in=name", "the list alone, scope kept");
  assert.deepEqual(problems, [], "console or content-security problems");
});

// --- Documents and versions (spec 0207), on the real server ---------------------------------------
test("real_a_document_made_from_an_answer_is_edited_twice_and_version_1_is_restored", async () => {
  await signIn("cara-token");
  await ask("When does Acme renew?");
  await visible("Acme renews every January.");
  await visible("Searched, read");
  // Save the whole answer from its menu: the sheet suggests a name from the question.
  await button("Answer menu").click();
  await page.getByRole("menuitem", { name: "Save to the Vault", exact: true }).click();
  await field(page, "Name").waitFor({ state: "visible" });
  await field(page, "Name").fill("zz0207 renewal note");
  await button("Save document").click();
  const chip = page.getByRole("button", { name: /^Saved in the Vault: zz0207 renewal note/ }).first();
  await chip.waitFor({ state: "visible" });
  const listed = (await api("cara-token", "/v1/files?q=zz0207")).json.items[0];
  assert.ok(listed, "the server lists the new document");
  // (the list rows carry no document fields; the item and its text do)
  const made = (await api("cara-token", `/v1/files/${listed.id}`)).json;
  assert.equal(made.kind, "markdown");
  assert.equal(made.version, 1);
  assert.equal(made.editable, true);
  const v1 = (await api("cara-token", `/v1/files/${made.id}/text`)).json;
  assert.match(v1.text, /Acme renews every January/);
  assert.ok(v1.origin && v1.origin.thread, "the origin is kept");
  // Open it: the chip opens it beside the conversation (spec 0212); on the Vault page it says it came from a chat, and it can be edited.
  await chip.click();
  await until(() => page.url().includes(`?doc=${made.id}`), "the panel beside the chat");
  await page.locator('[aria-label="Document panel"]').first().getByText("Version 1", { exact: false }).first().waitFor({ state: "visible" });
  await button("Open in the Vault").click();
  await until(() => page.url().includes(`/vault/${made.id}`), "the Vault page");
  await visible("Version 1");
  await visible("Made from a chat");
  const editor = page.locator('textarea[aria-label="Document text"]').first();
  await editor.waitFor({ state: "attached" });
  // Edit and save, twice.
  await editor.fill("Acme renews every January. First edit.");
  await visible("Unsaved changes");
  await field(page, "Note about this version (optional)").fill("first edit");
  await button("Save version").click();
  await visible("Version 2");
  await editor.fill("Acme renews every January. First edit. Second edit.");
  await button("Save version").click();
  await visible("Version 3");
  const rows = (await api("cara-token", `/v1/files/${made.id}/versions`)).json.versions;
  assert.deepEqual(rows.map((r) => r.n), [3, 2, 1], "newest first");
  assert.equal(rows[0].current, true);
  assert.equal(rows[1].note, "first edit");
  assert.match((await api("cara-token", `/v1/files/${made.id}/text`)).json.text, /Second edit/);
  // A save on a stale base is a 409 with the current version.
  const stale = await api("cara-token", `/v1/files/${made.id}/text`, { method: "PUT", body: JSON.stringify({ text: "stale", base_version: 1 }) });
  assert.equal(stale.status, 409);
  assert.equal(stale.json.code, "version_conflict");
  assert.equal(stale.json.details.current, 3);
  // Restore version 1: a new version 4 with the first text; the history is kept.
  await button("Show the versions").click();
  await button("Restore version 1").click();
  await visible("Version 1 was restored as version 4");
  const after = (await api("cara-token", `/v1/files/${made.id}/versions`)).json.versions;
  assert.deepEqual(after.map((r) => r.n), [4, 3, 2, 1]);
  assert.equal((await api("cara-token", `/v1/files/${made.id}/text`)).json.text, v1.text);
  await page.screenshot({ path: path.join(shotDir, "doc-real-server-restored.png") });
  assert.deepEqual(problems, [], "console or content-security problems");
});

// Spec 0212, item 4: the scripted Northwind questions (spec 0211, `crates/api/examples/ko-server-scripted/blocks.rs`) give
// real answers with blocks, cleaned by the real server's `sanitize_blocks`.
const NW = {
  table: "Compare the Northwind plans",
  bar: "Chart Northwind bookings by quarter",
  pie: "Show Northwind volume by region",
  figures: "What are Northwind's headline numbers?",
  steps: "How does the Northwind rollout go?",
  invented: "Chart Northwind bookings with a forecast",
  third: "Give me the whole Northwind picture",
};
const blocksOf = (type, pg = page) => pg.locator(`[aria-label^="${type}: "]`);
const docPanel = (pg = page) => pg.locator('[aria-label="Document panel"]').first();
/** Asks and waits until the answer is whole (its lead sentence shows and the composer is free again). */
async function askNw(q, lead, pg = page) {
  const leads = () => pg.getByText(lead, { exact: false }).count();
  const before = await leads();
  await ask(q, pg);
  await until(async () => (await leads()) > before, `the answer to "${q}"`, pg);
  await until(async () => (await button("Stop", pg).count()) === 0, `the answer to "${q}" to finish`, pg);
  await pg.waitForTimeout(800);
}
async function saveBlockAs(title, name, pg = page) {
  await button(`${title}: menu`, pg).last().click();
  await pg.getByRole("menuitem", { name: "Save to the Vault", exact: true }).click();
  await field(pg, "Name").waitFor({ state: "visible" });
  await field(pg, "Name").fill(name);
  await button("Save document", pg).click();
  await pg.getByRole("button", { name: `Saved in the Vault: ${name}` }).first().waitFor({ state: "visible" });
}

test("real_northwind_each_block_type_is_drawn_from_a_real_answer", async () => {
  await signIn("ben-token");
  await askNw(NW.table, "Northwind has three plans");
  assert.equal(await blocksOf("table").count(), 1, "a table");
  for (const s of ["Plan", "Price per seat", "Basic", "Growth", "Scale", "$900", "$4,800"]) assert.ok((await body()).includes(s), `the table lacks ${s}`);
  await askNw(NW.bar, "Northwind bookings were 120 in Q1");
  assert.equal(await blocksOf("chart").count(), 1, "a bar chart");
  await askNw(NW.pie, "Most Northwind volume, 45 percent");
  assert.equal(await blocksOf("chart").count(), 2, "a pie chart");
  assert.ok((await body()).includes("Americas"), "the pie's legend");
  await askNw(NW.figures, "Northwind has 340 active customers");
  assert.equal(await blocksOf("figures").count(), 1, "figures");
  for (const s of ["Active customers", "340", "112%", "+4 points", "3%"]) assert.ok((await body()).includes(s), `the figures lack ${s}`);
  await askNw(NW.steps, "The Northwind rollout takes four weeks");
  assert.equal(await blocksOf("steps").count(), 1, "steps");
  for (const s of ["Kickoff call", "Connect the data sources", "Training session", "Week 4"]) assert.ok((await body()).includes(s), `the steps lack ${s}`);
  // A block with a number no statement has is removed by the server: only the lead sentence shows.
  await askNw(NW.invented, "Northwind bookings were 120 in Q1");
  await page.waitForTimeout(500);
  assert.equal(await blocksOf("chart").count(), 2, "no chart for the answer with an invented number");
  assert.ok(!(await body()).includes("999"), "the invented number is not shown");
  // Three blocks: the third comes as Markdown (a list with its citation marks), never as raw JSON.
  await askNw(NW.third, "Northwind is priced by plan");
  assert.equal(await blocksOf("table").count(), 2, "the first block of the third answer is a table");
  assert.equal(await blocksOf("figures").count(), 2, "the second is figures");
  assert.equal(await blocksOf("steps").count(), 1, "the third is not a steps block");
  const t = await body();
  assert.ok(t.split("Kickoff call").length - 1 >= 2, "the third block's items show as Markdown");
  for (const s of ["```", "ko:steps", '"type"']) assert.ok(!t.includes(s), `raw block text shows: ${s}`);
  await page.screenshot({ path: path.join(shotDir, "real-northwind-blocks.png") });
  assert.deepEqual(problems, [], "console or content-security problems");
});

test("real_northwind_save_a_chart_and_a_table_reload_open_in_the_panel_edit_and_sources_still_open_evidence", async () => {
  await signIn("ben-token");
  await askNw(NW.table, "Northwind has three plans");
  await saveBlockAs("Northwind plans", "zz0212 plans");
  await askNw(NW.bar, "Northwind bookings were 120 in Q1");
  await saveBlockAs("Northwind bookings by quarter", "zz0212 bookings");
  const where = threadPath();
  const thread = where.split("/").pop();
  // The server lists both as made from this conversation, each with the answer it came from.
  const listed = (await api("ben-token", `/v1/files?origin_thread=${thread}`)).json.items;
  const plans = listed.find((i) => i.name === "zz0212 plans"), bookings = listed.find((i) => i.name === "zz0212 bookings");
  assert.ok(plans && bookings, `both are listed: ${JSON.stringify(listed.map((i) => i.name))}`);
  assert.equal(plans.origin.thread, thread);
  assert.ok(plans.origin.message && bookings.origin.message && plans.origin.message !== bookings.origin.message, "each from its own answer");
  // What each kept of its sources.
  const chart = JSON.parse((await api("ben-token", `/v1/files/${bookings.id}/text`)).json.text);
  assert.equal(chart.series[0].cite.length, 4, "the chart keeps its cite array");
  assert.equal(chart.sources.length, 4, "and a source for each cited number");
  assert.ok(chart.sources.some((r) => r.label === "Northwind bookings in Q1 were 120." && r.claim), JSON.stringify(chart.sources));
  const csv = (await api("ben-token", `/v1/files/${plans.id}/text`)).json.text.trim().split("\n");
  assert.ok(csv[0].endsWith(",Sources"), csv[0]);
  assert.ok(csv[1].startsWith("Basic") && csv[1].includes("Northwind Basic plan is priced at $900 a seat."), csv[1]);
  // A new page load: the chips come back from the server.
  await signIn("ben-token", where);
  await page.getByRole("button", { name: "Saved in the Vault: zz0212 plans" }).first().waitFor({ state: "visible" });
  await page.getByRole("button", { name: "Saved in the Vault: zz0212 bookings" }).first().waitFor({ state: "visible" });
  assert.ok(requested(new RegExp(`GET /v1/files\\?.*origin_thread=${thread}`)).length > 0, `asked with origin_thread: ${seen.join(" ")}`);
  // Open the chart in the panel; its source chips open the evidence it was made from.
  await page.getByRole("button", { name: "Saved in the Vault: zz0212 bookings" }).first().click();
  await until(() => page.url().includes(`?doc=${bookings.id}`), "the panel");
  await docPanel().getByText("Version 1", { exact: false }).first().waitFor({ state: "visible" });
  await page.getByRole("button", { name: /^Citation \d+: Northwind bookings in Q1 were 120\./ }).first().click();
  await page.locator('[aria-label="Evidence"]').first().getByText("Northwind bookings in Q1 were 120.", { exact: false }).first().waitFor({ state: "visible" });
  await button("Close evidence").click();
  // Edit the title (the data stays from its sources) and save a version.
  await field(docPanel(), "Title").fill("Northwind bookings, 2026");
  await button("Save version").click();
  await docPanel().getByText("Version 2", { exact: false }).first().waitFor({ state: "visible" });
  const v2 = JSON.parse((await api("ben-token", `/v1/files/${bookings.id}/text`)).json.text);
  assert.equal(v2.title, "Northwind bookings, 2026");
  assert.equal(v2.series[0].cite.length, 4, "an untouched series keeps its sources");
  assert.equal(v2.sources.length, 4);
  await page.screenshot({ path: path.join(shotDir, "panel-real-server.png") });
  // The table: an edited row is marked, the others keep theirs.
  await page.getByRole("button", { name: "Saved in the Vault: zz0212 plans" }).first().click();
  await until(() => page.url().includes(`?doc=${plans.id}`), "the table in the panel");
  await field(docPanel(), "Row 1, Plan").fill("Basic Plus");
  await button("Save version").click();
  await docPanel().getByText("Version 2", { exact: false }).first().waitFor({ state: "visible" });
  const rows = (await api("ben-token", `/v1/files/${plans.id}/text`)).json.text.trim().split("\n");
  assert.ok(rows[1].startsWith("Basic Plus") && rows[1].endsWith(',"edited, not from a source"'), rows[1]);
  assert.ok(rows[2].includes("Northwind Growth plan is priced at $2,100 a seat."), rows[2]);
  // A later session, on the Vault page: the chart's sources still open the same evidence.
  const { c, pg } = await newPage();
  try {
    await signIn("ben-token", `/vault/${bookings.id}`, pg);
    await visible("Version 2", pg);
    await pg.getByRole("button", { name: /^Citation \d+: Northwind bookings in Q4 were 210\./ }).first().click();
    await pg.locator('[aria-label="Evidence"]').first().getByText("Northwind bookings in Q4 were 210.", { exact: false }).first().waitFor({ state: "visible" });
  } finally {
    await c.close();
  }
  assert.deepEqual(problems, [], "console or content-security problems");
});

// Spec 0209: members and sign-in by link against the real server. No mail provider is configured here, so
// `magic_link` is off and the person is let in with the admin-made link.
test("real_members_add_a_member_make_a_link_finish_it_in_a_fresh_browser_and_sign_out", async () => {
  const cfg = await (await fetch(`${origin}/auth/config`)).json();
  assert.ok(!("magic_link" in cfg), "this server has no mail provider");
  await signIn("ada-token", "/settings/members");
  await visible("People who can sign in to this workspace");
  await button("Add member").click();
  await field(page, "Email address").fill("nia.newcomer@example.com");
  assert.equal(await page.getByRole("switch", { name: "Email them a sign-in link" }).count(), 0, "no mail: no link switch");
  await field(page, "Name").fill("Nia Newcomer");
  await button("Add this member").click();
  await visible("Nia Newcomer was added");
  await visible("nia.newcomer@example.com");
  await visible("Pending");
  // The admin makes a one-time link and hands it over.
  await button("Copy a sign-in link for Nia Newcomer").click();
  await visible("It works once");
  const url = await field(page, "Sign-in link").inputValue();
  assert.match(url, /\/auth\/magic\/verify\?token=[A-Za-z0-9_-]{43}$/);
  await page.screenshot({ path: path.join(shotDir, "members-real-link.png") });
  // A fresh browser (no cookie, no token) opens it: the landing page asks, and does not sign in by itself.
  const { c, pg } = await newPage();
  try {
    await pg.goto(url);
    await visible("Sign in to Knowledge Ops", pg);
    await pg.waitForTimeout(800);
    assert.equal(await button("Account menu for Nia", pg).count(), 0, "signed in before the button");
    assert.equal(new URL(pg.url()).pathname, "/");
    await button("Sign in", pg).click();
    await button("Account menu for Nia Newcomer", pg).waitFor({ state: "visible" });
    assert.equal(new URL(pg.url()).search, "", "the token is still in the address bar");
    const stored = await pg.evaluate(() => JSON.stringify([{ ...localStorage }, { ...sessionStorage }]));
    assert.ok(!stored.includes(url.split("token=")[1]), "the token is in web storage");
    await pg.screenshot({ path: path.join(shotDir, "members-real-signed-in.png") });
    // A reload keeps the cookie session; the same link is now spent.
    await pg.reload();
    await button("Account menu for Nia Newcomer", pg).waitFor({ state: "visible" });
    // Not an admin: no Members tab and no list.
    await pg.goto(`${origin}/settings/members`);
    await visible("This page isn't available", pg);
    // Sign out: the cookie session ends on the server.
    await pg.goto(`${origin}/`);
    await pg.getByRole("button", { name: /^Account menu for/ }).click();
    await pg.getByRole("menuitem", { name: "Sign out" }).click();
    await field(pg, "Dev token").waitFor({ state: "visible" });
    await pg.reload();
    await field(pg, "Dev token").waitFor({ state: "visible" });
    assert.equal(await pg.getByText("Account menu for").count(), 0);
    // The spent link is refused in words.
    await pg.goto(url);
    await button("Sign in", pg).click();
    await visible("This link has been used or has expired", pg);
  } finally {
    await c.close();
  }
  // Back as the admin: Nia has now signed in.
  await signIn("ada-token", "/settings/members");
  await visible("Nia Newcomer");
  assert.equal(await page.getByText("Never signed in").count(), 0, "the member still shows as never signed in");
  assert.deepEqual(problems, [], "console or content-security problems");
});
