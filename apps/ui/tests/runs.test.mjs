// Spec 0230: conversations that answer in parallel, against the mock API (whose runs have the shapes of spec 0229:
// GET /v1/runs, GET /v1/threads/{id}/run, POST /v1/threads/{id}/stop, `running` and `last_turn_at` on the rows).
// Run with `node tests/run.mjs` (the app must be built first).
import test, { before, after, beforeEach, afterEach } from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { startMock, Q } from "./mock-api.mjs";
import { assertNoOverflow } from "./overflow.mjs";
import { forceNarrowMeasure } from "./forced.mjs";

const require = createRequire(import.meta.url);
const { chromium } = require("playwright");

const here = path.dirname(fileURLToPath(import.meta.url));
const staticDir = process.env.UI_OUT_DIR ?? path.join(here, "..", ".nsh", "out", "KnowledgeOps");
const shotDir = path.join(here, "..", "docs");
const LONG = 20000;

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

const text = (t, pg = page) => pg.getByText(t, { exact: false }).first();
const visible = async (t, pg = page) => text(t, pg).waitFor({ state: "visible" });
const field = (pg, label) => pg.locator(`input[aria-label="${label}"], textarea[aria-label="${label}"]`);
const composer = (pg = page) => field(pg, "Question");
const button = (name, pg = page) => pg.getByRole("button", { name, exact: true });
const recent = (title, pg = page) => button(`Recent: ${title}`, pg);
const threadPath = (pg = page) => new URL(pg.url()).pathname;
const askPaths = () => mock.log.filter((r) => r.method === "POST" && /^\/v1\/threads\/[^/]+\/ask$/.test(r.path));
const stopPaths = () => mock.log.filter((r) => r.method === "POST" && /^\/v1\/threads\/[^/]+\/stop$/.test(r.path));
const followPaths = () => mock.log.filter((r) => r.method === "GET" && /^\/v1\/threads\/[^/]+\/run$/.test(r.path));
const working = () => mock.runs.filter((r) => r.state === "working");
const runOf = (message) => mock.runs.find((r) => r.message === message);
const threadOf = (id) => mock.state.threads.find((t) => t.id === id);
/** The toast's Open button (one toast of this kind at a time). */
const openButton = (pg = page) => pg.locator('[role="button"][aria-label="Open"]').last();
const until = async (fn, what, pg = page) => {
  for (let i = 0; i < 300; i++) {
    if (await fn()) return;
    await pg.waitForTimeout(50);
  }
  assert.fail(`timed out waiting for ${what}`);
};

async function signIn(token, startPath = "/", pg = page) {
  await pg.goto(mock.url + startPath);
  await field(pg, "Dev token").fill(token);
  await pg.getByRole("button", { name: "Sign in" }).click();
  await button("New question", pg).first().waitFor({ state: "visible" }).catch(async () => {
    await button("More", pg).waitFor({ state: "visible" });
  });
}
async function ask(q, pg = page) {
  await composer(pg).fill(q);
  await pg.keyboard.press("Enter");
}
/** Asks `q` in a new conversation and waits until its run is working on the server; returns the thread's id. */
async function askHeld(q, pg = page) {
  await ask(q, pg);
  await until(() => runOf(q)?.state === "working", `the run of "${q}"`, pg);
  return runOf(q).thread;
}
/** The answers are held on the server before they are written (the steps come as usual). */
function holdAnswers(opts) {
  mock.releaseAsk();
  mock.holdRuns(opts);
}

// --- Rule 1: one stream per thread ---------------------------------------------------------------------------------------

test("ui_switching_threads_keeps_the_answer_coming", async () => {
  await signIn("ann-token");
  holdAnswers();
  const id = await askHeld(Q.default);
  await visible("Let me look through what's recorded");
  // Another thread opens; the answer goes on.
  await recent("Contoso renewal terms").click();
  await visible("Contoso has been a customer since 2019");
  await recent(`${Q.default}, answering`).waitFor({ state: "visible" });
  assert.equal(mock.aborted, 0, "opening another thread closed the stream");
  assert.equal(stopPaths().length, 0);
  mock.releaseRuns();
  await until(() => runOf(Q.default).state === "done", "the answer to finish");
  assert.equal(threadOf(id).turns.length, 1, "the answer was not stored");
  // Back in the first thread: the answer is there, asked once.
  await page.getByRole("button", { name: new RegExp(`^Recent: ${Q.default.replace(/[?]/g, "\\?")}`) }).click();
  await until(() => threadPath() === `/t/${id}`, "the first thread");
  await visible("Northwind has 42 active customers");
  assert.equal(askPaths().length, 1, "the question was asked again");
  assert.equal(await text("You stopped this answer.").count(), 0);
});

test("ui_two_threads_answer_at_once", async () => {
  await signIn("ann-token");
  holdAnswers();
  const first = await askHeld(Q.default);
  await button("New question").first().click();
  const second = await askHeld(Q.contoso);
  assert.notEqual(first, second);
  assert.equal(working().length, 2);
  // Rule 7: two or more answering come first, under "Answering now".
  await visible("Answering now");
  await recent(`${Q.default}, answering`).waitFor({ state: "visible" });
  await recent(`${Q.contoso}, answering`).waitFor({ state: "visible" });
  // The first finishes while the second is on screen.
  mock.releaseRun(first);
  await until(() => runOf(Q.default).state === "done", "the first answer");
  await visible(`Answer ready: ${Q.default}`);
  assert.equal(runOf(Q.contoso).state, "working");
  mock.releaseRuns();
  await visible("Contoso has been a customer since 2019");
  assert.equal(threadPath(), `/t/${second}`);
  assert.equal(threadOf(first).turns.length, 1);
  assert.equal(threadOf(second).turns.length, 1);
  assert.equal(askPaths().length, 2);
  assert.equal(mock.aborted, 0);
});

// --- Rule 2: Stop ---------------------------------------------------------------------------------------------------------

test("ui_stop_stops_on_the_server", async () => {
  await signIn("ann-token");
  holdAnswers();
  const id = await askHeld(Q.default);
  await visible("Let me look through what's recorded");
  await button("Stop").click();
  await until(() => stopPaths().length === 1, "the stop request");
  assert.equal(stopPaths()[0].path, `/v1/threads/${id}/stop`);
  await until(() => runOf(Q.default).state === "stopped", "the run to stop on the server");
  await visible("You stopped this answer.");
  await visible("Let me look through what's recorded"); // what arrived stays
  await button("Send").waitFor({ state: "visible" });
  // Nothing is stored, even once the server would have gone on.
  mock.releaseRuns();
  await page.waitForTimeout(300);
  assert.equal(threadOf(id).turns.length, 0);
});

test("ui_late_stop_lets_the_answer_arrive", async () => {
  await signIn("ann-token");
  holdAnswers({ finishing: true });
  const id = await askHeld(Q.default);
  await until(() => mock.runs.some((r) => r.message === Q.default && r.finishing), "the answer to be being saved");
  await button("Stop").click();
  await until(() => stopPaths().length === 1, "the stop request");
  await page.waitForTimeout(300);
  // 409 finishing: the stream stays open and the answer arrives.
  assert.equal(await text("You stopped this answer.").count(), 0);
  assert.equal(mock.aborted, 0, "the stream was closed");
  mock.releaseRuns();
  await visible("Northwind has 42 active customers");
  assert.equal(await text("You stopped this answer.").count(), 0);
  assert.equal(threadOf(id).turns.length, 1);
});

// --- Rule 3: following a run again ----------------------------------------------------------------------------------------

test("ui_reload_reattaches_a_running_answer", async () => {
  // The run goes on when the page's stream closes, as on the server.
  mock.state.runsSurviveClose = true;
  await signIn("ann-token");
  holdAnswers();
  const id = await askHeld(Q.default);
  await until(() => threadPath() === `/t/${id}`, "the thread's address");
  await visible("Let me look through what's recorded");
  await page.reload();
  await field(page, "Dev token").waitFor({ state: "visible" });
  await field(page, "Dev token").fill("ann-token");
  await page.getByRole("button", { name: "Sign in" }).click();
  // The turn is rebuilt from the run: the question and the steps so far, still answering.
  await until(() => followPaths().some((r) => r.path === `/v1/threads/${id}/run`), "the run to be followed again");
  await visible(Q.default);
  await visible("Let me look through what's recorded");
  await button("Stop").waitFor({ state: "visible" });
  mock.releaseRuns();
  await visible("Northwind has 42 active customers");
  assert.equal(askPaths().length, 1, "the question was asked again");
  assert.equal(threadOf(id).turns.length, 1);
  await button("Send").waitFor({ state: "visible" });
});

// --- Rule 4: the most answers at once ----------------------------------------------------------------------------------

test("ui_too_many_running_keeps_the_question", async () => {
  mock.state.maxRuns = 2;
  await signIn("ann-token");
  holdAnswers();
  await askHeld(Q.default);
  await button("New question").first().click();
  await askHeld(Q.contoso);
  await button("New question").first().click();
  await ask(Q.payment);
  await visible("2 answers are already running. Wait for one to finish.");
  assert.equal(await composer().inputValue(), Q.payment, "the question left the composer");
  assert.equal(working().length, 2);
  // Once one finishes, the same question is sent from the composer.
  mock.releaseRuns();
  await until(() => working().length === 0, "the answers to finish");
  await composer().focus();
  await page.keyboard.press("Enter");
  await visible("Contoso pays net 30");
  assert.equal(await text("answers are already running").count(), 0);
});

// --- Rule 5: Recent -------------------------------------------------------------------------------------------------------

test("ui_recent_shows_answering_and_new_answer", async () => {
  await signIn("ann-token");
  holdAnswers();
  const id = await askHeld(Q.default);
  await recent(`${Q.default}, answering`).waitFor({ state: "visible" });
  await recent("Contoso renewal terms").click();
  await visible("Contoso has been a customer since 2019");
  mock.releaseRuns();
  await until(() => runOf(Q.default).state === "done", "the answer");
  // Answered while not on screen: a new answer.
  await recent(`${Q.default}, new answer`).waitFor({ state: "visible" });
  // A thread never opened on this device has no dot.
  await recent("How we onboard new customers").waitFor({ state: "visible" });
  // Opened, it is seen.
  await recent(`${Q.default}, new answer`).click();
  await until(() => threadPath() === `/t/${id}`, "the thread");
  await visible("Northwind has 42 active customers");
  await recent(Q.default).waitFor({ state: "visible" });
  // The last-open time is kept on the device: after a reload it is still seen.
  await recent("Contoso renewal terms").click();
  await visible("Contoso has been a customer since 2019");
  await page.reload();
  await field(page, "Dev token").fill("ann-token");
  await page.getByRole("button", { name: "Sign in" }).click();
  await recent(Q.default).waitFor({ state: "visible" });
  assert.equal(await recent(`${Q.default}, new answer`).count(), 0);
});

// --- Rule 6: the toast ----------------------------------------------------------------------------------------------------

test("ui_answer_ready_toast_opens_the_thread", async () => {
  await signIn("ann-token");
  holdAnswers();
  const first = await askHeld(Q.default);
  await button("New question").first().click();
  const second = await askHeld(Q.contoso);
  await recent("Contoso renewal terms").click();
  await until(() => threadPath() === "/t/t-contoso", "the seeded thread");
  // Two answers finish off screen: one toast at a time, the latest.
  mock.releaseRun(first);
  await visible(`Answer ready: ${Q.default}`);
  mock.releaseRun(second);
  await visible(`Answer ready: ${Q.contoso}`);
  await page.waitForTimeout(800);
  // The toasts themselves (alert role, named by their words): the latest only.
  const ready = await page.locator('[role="alert"]').evaluateAll((els) =>
    els.map((el) => el.getAttribute("aria-label") ?? "").filter((l) => l.startsWith("Answer ready")),
  );
  assert.deepEqual(ready, [`Answer ready: ${Q.contoso}`], "the earlier toast stayed");
  // Open goes to the thread.
  await openButton().click();
  await until(() => threadPath() === `/t/${second}`, "the answered thread");
  await visible("Contoso has been a customer since 2019");
  // An answer in the thread on screen needs no toast.
  mock.releaseRuns();
  holdAnswers();
  await ask(Q.followUp);
  await until(() => runOf(Q.followUp)?.state === "working", "the follow-up's run");
  mock.releaseRuns();
  await visible("Contoso earns a 3% volume rebate");
  await page.waitForTimeout(500);
  assert.equal(await page.locator('[role="alert"][aria-label^="Answer ready"]').count(), 0, "a toast for the thread on screen");
});

// --- Phone, light and dark ---------------------------------------------------------------------------------------------

test("ui_runs_phone_light_and_dark_screens", async () => {
  const shot = (pg, name) => pg.screenshot({ path: path.join(shotDir, name) });
  const big = async (loc, what) => {
    const b = await loc.boundingBox();
    assert.ok(b, `${what} is not on screen`);
    assert.ok(b.width >= 43.5 && b.height >= 43.5, `${what} is ${b.width}x${b.height}, under 44 points`);
  };
  for (const scheme of ["light", "dark"]) {
    mock.reset();
    const context = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 3, isMobile: true, hasTouch: true, colorScheme: scheme });
    await forceNarrowMeasure(context);
    const pg = await context.newPage();
    pg.setDefaultTimeout(LONG);
    const where = (what) => `${what}, phone, ${scheme}`;
    try {
      await signIn("ann-token", "/", pg);
      mock.state.maxRuns = 1;
      holdAnswers();
      await askHeld(Q.default, pg);
      await visible("Let me look through what's recorded", pg);
      // Another conversation, from the More sheet; the first answers on.
      await button("More", pg).click();
      await recent("Contoso renewal terms", pg).click();
      await visible("Contoso has been a customer since 2019", pg);
      // The most answers at once (one here), said under the composer; the question stays.
      await ask(Q.payment, pg);
      await visible("1 answer is already running. Wait for it to finish.", pg);
      assert.equal(await composer(pg).inputValue(), Q.payment);
      await pg.waitForTimeout(400);
      await shot(pg, `runs-too-many-phone-${scheme}.png`);
      await assertNoOverflow(pg, where("too many"));
      // Recent in the More sheet: the first conversation is answering.
      await button("More", pg).click();
      const row = recent(`${Q.default}, answering`, pg);
      await row.waitFor({ state: "visible" }).catch(async (e) => {
        // Says what the sheet showed instead, so a failure in CI can be read without a rerun.
        const labels = await pg.locator('[role="button"]').evaluateAll((els) =>
          els.map((el) => el.getAttribute("aria-label") ?? "").filter((l) => l.startsWith("Recent:")),
        );
        const runs = mock.runs.map((r) => `${r.thread}:${r.state}:${r.message}`);
        throw new Error(`${e.message}\nRecent rows: ${JSON.stringify(labels)}\nRuns: ${JSON.stringify(runs)}`);
      });
      await pg.waitForTimeout(500);
      await big(row, "an answering row");
      await shot(pg, `runs-answering-phone-${scheme}.png`);
      await assertNoOverflow(pg, where("answering"));
      await pg.keyboard.press("Escape");
      await row.waitFor({ state: "hidden", timeout: 3000 }).catch(async () => {
        await pg.mouse.click(195, 40); // the backdrop above the sheet
        await row.waitFor({ state: "hidden" });
      });
      // The answer is ready: a toast with Open.
      mock.releaseRuns();
      await visible(`Answer ready: ${Q.default}`, pg);
      await pg.waitForTimeout(400);
      await big(openButton(pg), "Open on the toast");
      await shot(pg, `runs-toast-phone-${scheme}.png`);
      await assertNoOverflow(pg, where("toast"));
      // The More sheet lists it as a new answer.
      await button("More", pg).click();
      const fresh = recent(`${Q.default}, new answer`, pg);
      await fresh.waitFor({ state: "visible" });
      await pg.waitForTimeout(500);
      await big(fresh, "a row with a new answer");
      await shot(pg, `runs-new-answer-phone-${scheme}.png`);
      await assertNoOverflow(pg, where("new answer"));
      await fresh.click();
      await visible("Northwind has 42 active customers", pg);
    } finally {
      await context.close();
    }
  }
});
