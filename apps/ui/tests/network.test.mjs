// Spec 0219: the phone app survives ordinary network and session hiccups. Playwright against the mock API, with the
// failures made by routes (no answer, 502, a stream that breaks), the device's offline switch, the page's visibility and
// a keyboard that covers the page. Run with `node tests/run.mjs` (the app must be built first).
import test, { before, after, beforeEach, afterEach } from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { startMock, Q } from "./mock-api.mjs";
import { forceNarrowMeasure } from "./forced.mjs";

const require = createRequire(import.meta.url);
const { chromium } = require("playwright");

const here = path.dirname(fileURLToPath(import.meta.url));
const staticDir = process.env.UI_OUT_DIR ?? path.join(here, "..", ".nsh", "out", "KnowledgeOps");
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
const body = (pg = page) => pg.evaluate(() => document.body.innerText);
const field = (pg, label) => pg.locator(`input[aria-label="${label}"], textarea[aria-label="${label}"]`);
const composer = (pg = page) => field(pg, "Question");
const button = (name, pg = page) => pg.getByRole("button", { name, exact: true });
const askPaths = () => mock.log.filter((r) => r.method === "POST" && /^\/v1\/threads\/[^/]+\/ask$/.test(r.path));
const threadReads = () => mock.log.filter((r) => r.method === "GET" && /^\/v1\/threads\/[^/]+$/.test(r.path));
const requests = (method, p) => mock.log.filter((r) => r.method === method && r.path === p);
const until = async (fn, what, pg = page) => {
  for (let i = 0; i < 300; i++) {
    if (await fn()) return;
    await pg.waitForTimeout(50);
  }
  assert.fail(`timed out waiting for ${what}`);
};
/** Words that must never reach a person (spec 0219). */
const JARGON = [/Failed to fetch/i, /\(network\)/, /http_error/, /HTTP 50\d/, /stream_broken/, /cannot reach the server:/];
const noJargon = async (pg = page) => {
  const t = await body(pg);
  for (const j of JARGON) assert.ok(!j.test(t), `the screen shows ${j}: ${t.slice(0, 400)}`);
};

async function signIn(token, startPath = "/", pg = page) {
  await pg.goto(mock.url + startPath);
  await field(pg, "Dev token").fill(token);
  await pg.getByRole("button", { name: "Sign in" }).click();
  await button("New question", pg).first().waitFor({ state: "visible" }).catch(async () => {
    await button("More", pg).waitFor({ state: "visible" });
  });
}
const providerButton = (pg = page) => button("Continue with Fake ID", pg);
async function providerSignIn(pg = page, c = ctx) {
  const popup = c.waitForEvent("page");
  await providerButton(pg).click();
  const tab = await popup;
  tab.setDefaultTimeout(LONG);
  return tab;
}
const inApp = (pg = page) => button("New question", pg).first().waitFor({ state: "visible" }).catch(() => button("More", pg).waitFor({ state: "visible" }));
/** The frame the app's code runs in (nsh runs it in a frame of the page, same origin). */
const appFrame = (pg = page) => pg.frames().find((f) => f !== pg.mainFrame());
/** The page is hidden (a locked phone), `ms` pass on the app's clock, and it is shown again. */
async function awayFor(ms, pg = page) {
  await pg.evaluate(() => {
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "hidden" });
    document.dispatchEvent(new Event("visibilitychange"));
  });
  await appFrame(pg).evaluate((shift) => {
    const real = Date.now.bind(Date);
    Date.now = () => real() + shift;
  }, ms);
  await pg.evaluate(() => {
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "visible" });
    document.dispatchEvent(new Event("visibilitychange"));
  });
}
async function phone(c = { width: 390, height: 844 }) {
  const context = await browser.newContext({ viewport: c, deviceScaleFactor: 3, isMobile: true, hasTouch: true });
  await forceNarrowMeasure(context);
  const pg = await context.newPage();
  pg.setDefaultTimeout(LONG);
  return { context, pg };
}

// --- 1, 2: the first look -------------------------------------------------------------------------------------------

test("net_config_network_failure_shows_cant_reach_not_dev_token", async () => {
  let down = true;
  await page.route("**/auth/config", (r) => (down ? r.abort("internetdisconnected") : r.continue()));
  await page.goto(mock.url + "/");
  await visible("Can't reach the server");
  assert.equal(await field(page, "Dev token").count(), 0, "a failed request showed the Dev token box");
  assert.equal(await button("Sign in").count(), 0);
  await noJargon();
  down = false;
  await button("Try again").click();
  await field(page, "Dev token").waitFor({ state: "visible" });
  assert.equal(await text("Can't reach the server").count(), 0);
});

test("net_config_502_then_recovers_by_itself", async () => {
  let failures = 0;
  await page.route("**/auth/config", (r) => {
    if (failures < 1) {
      failures += 1;
      return r.fulfill({ status: 502, contentType: "text/html", body: "<html>Bad gateway</html>" });
    }
    return r.continue();
  });
  await page.goto(mock.url + "/");
  await visible("Can't reach the server");
  assert.equal(await field(page, "Dev token").count(), 0);
  // Tried again by itself (after a second): the sign-in card, with nothing pressed.
  await field(page, "Dev token").waitFor({ state: "visible" });
  assert.ok(requests("GET", "/auth/config").length >= 1);
});

test("net_me_502_keeps_signed_in_person_out_of_sign_in_card", async () => {
  Object.assign(mock.state.auth, { oidc: true, devTokens: false, session: true });
  await ctx.addCookies([{ name: "ko_session", value: "mock-session", url: mock.url }]);
  let down = true;
  await page.route("**/v1/me", (r) => (down ? r.fulfill({ status: 502, body: "" }) : r.continue()));
  await page.goto(mock.url + "/");
  await visible("Can't reach the server");
  assert.equal(await providerButton().count(), 0, "a signed-in person was shown the sign-in card");
  await noJargon();
  down = false;
  await button("Try again").click();
  await visible("What would you like to know, Ann?");
});

test("net_me_401_shows_sign_in", async () => {
  Object.assign(mock.state.auth, { oidc: true, devTokens: false, session: false });
  await page.goto(mock.url + "/");
  await providerButton().waitFor({ state: "visible" });
  assert.equal(await text("Can't reach the server").count(), 0);
});

// --- 3: a session that ends mid-send ---------------------------------------------------------------------------------

async function cookieSignIn() {
  Object.assign(mock.state.auth, { oidc: true, devTokens: false });
  await page.goto(mock.url + "/");
  await providerSignIn();
  await inApp();
}

test("net_session_end_keeps_question_and_files_for_that_person", async () => {
  await cookieSignIn();
  await button("Attach: pick from the Vault").click();
  await visible("Pick a file from the Vault");
  await button("Attach Returns policy.docx").click();
  await button("Remove Returns policy.docx").waitFor({ state: "visible" });
  // The session ends on the server; the question is sent and refused.
  mock.state.auth.session = false;
  await composer().fill("What is our returns window?");
  await page.keyboard.press("Enter");
  await providerButton().waitFor({ state: "visible" });
  await visible("Your session ended. Sign in again.");
  // The same person signs in again: the question and its file are back, unsent.
  await providerSignIn();
  await inApp();
  await visible("Your question was kept. Send it when you're ready.");
  assert.equal(await composer().inputValue(), "What is our returns window?");
  await button("Remove Returns policy.docx").waitFor({ state: "visible" });
  assert.equal(askPaths().length, 0, "nothing was asked while signed out");
  mock.releaseAsk();
  await composer().press("Enter");
  await until(() => askPaths().length === 1, "the kept question to be sent");
  assert.equal(askPaths()[0].body.message, "What is our returns window?");
  assert.equal(askPaths()[0].body.attachments.length, 1);
});

test("net_session_end_question_not_shown_to_someone_else", async () => {
  await cookieSignIn();
  mock.state.auth.session = false;
  await composer().fill("Ann's private question");
  await page.keyboard.press("Enter");
  await providerButton().waitFor({ state: "visible" });
  // Someone else signs in on this device.
  mock.state.auth.person = "lea-token";
  await providerSignIn();
  await inApp();
  await page.waitForTimeout(300);
  assert.equal(await composer().inputValue(), "");
  assert.ok(!(await body()).includes("Ann's private question"));
  assert.ok(!(await body()).includes("Your question was kept"));
});

// --- 4, 5: a broken stream, and coming back to the tab ---------------------------------------------------------------

/** The ask stream reaches the server whole (it saves the turn) but the browser gets only its first event. */
async function breakTheStream(times = 1) {
  let left = times;
  await page.route(/\/v1\/threads\/[^/]+\/ask$/, async (r) => {
    if (left <= 0) return r.continue();
    left -= 1;
    const res = await r.fetch();
    const whole = await res.text();
    const first = whole.split("\n\n")[0] + "\n\n";
    return r.fulfill({ status: 200, headers: { "content-type": "text/event-stream" }, body: first });
  });
}

test("net_broken_stream_reads_the_saved_answer", async () => {
  await signIn("ann-token");
  mock.releaseAsk();
  await breakTheStream();
  await composer().fill(Q.default);
  await page.keyboard.press("Enter");
  await visible("Northwind has 42 active customers");
  assert.equal(askPaths().length, 1, "the question was asked again");
  assert.ok(threadReads().length >= 1, "the thread was read back");
  assert.equal(await text("The connection dropped").count(), 0);
});

test("net_try_again_reads_saved_answer_before_asking", async () => {
  await signIn("ann-token");
  mock.releaseAsk();
  await breakTheStream();
  // The read-back fails too at first (still no signal): the turn shows the plain error and Try again.
  let readDown = true;
  await page.route(/\/v1\/threads\/[^/]+$/, (r) => (readDown && r.request().method() === "GET" ? r.abort("internetdisconnected") : r.continue()));
  await composer().fill(Q.default);
  await page.keyboard.press("Enter");
  await visible("The connection dropped before the answer finished.");
  await noJargon();
  readDown = false;
  await button("Try again").click();
  await visible("Northwind has 42 active customers");
  assert.equal(askPaths().length, 1, "Try again asked the question again instead of reading the saved answer");
});

test("net_tab_visible_again_refreshes_lists", async () => {
  await signIn("ann-token");
  const threadsBefore = requests("GET", "/v1/threads").length;
  const countBefore = mock.log.filter((r) => r.method === "GET" && r.path.startsWith("/v1/conflicts")).length;
  mock.addThread({ id: "th-meanwhile", title: "Asked on another device", turns: [{ question: "Hello?", answer: { text: "Hello.", citations: [], confidence: 0.9 } }] });
  // A short look away refreshes nothing.
  await awayFor(1000);
  await page.waitForTimeout(300);
  assert.equal(requests("GET", "/v1/threads").length, threadsBefore);
  // A long one does.
  await awayFor(60_000);
  await until(() => requests("GET", "/v1/threads").length > threadsBefore, "the Recent list to be read again");
  await until(() => mock.log.filter((r) => r.method === "GET" && r.path.startsWith("/v1/conflicts")).length > countBefore, "the badge to be read again");
  await visible("Asked on another device");
});

test("net_broken_stream_is_recovered_when_the_tab_is_shown", async () => {
  await signIn("ann-token");
  mock.releaseAsk();
  await breakTheStream();
  let readDown = true;
  await page.route(/\/v1\/threads\/[^/]+$/, (r) => (readDown && r.request().method() === "GET" ? r.abort("internetdisconnected") : r.continue()));
  await composer().fill(Q.default);
  await page.keyboard.press("Enter");
  await visible("The connection dropped before the answer finished.");
  readDown = false;
  await awayFor(2000);
  await visible("Northwind has 42 active customers");
  assert.equal(askPaths().length, 1);
});

// --- 6, 7, 8, 9: time limits, plain words, offline, Try again ---------------------------------------------------------

test("net_stream_idle_timeout_marks_the_turn_broken_and_try_again_asks_again", async () => {
  await page.clock.install();
  await signIn("ann-token");
  // The server sends its first event and then nothing (the stream is held): after a minute without a byte it is broken.
  await composer().fill(Q.default);
  await page.keyboard.press("Enter");
  await visible("Let me look through what's recorded");
  await page.clock.fastForward(61_000);
  await visible("The connection dropped before the answer finished.");
  await until(() => mock.aborted === 1, "the server to see the stream closed");
  await noJargon();
  // Nothing was saved, so Try again reads the thread and then asks again.
  mock.releaseAsk();
  const reads = threadReads().length;
  await button("Try again").click();
  await visible("Northwind has 42 active customers");
  assert.ok(threadReads().length > reads, "Try again did not look for a saved answer first");
  assert.equal(askPaths().length, 2);
});

test("net_502_error_text_is_plain_and_retry_loads", async () => {
  await signIn("ann-token");
  let down = true;
  await page.route("**/v1/memory", (r) => (down && r.request().method() === "GET" ? r.fulfill({ status: 502, contentType: "text/html", body: "<h1>502</h1>" }) : r.continue()));
  await page.getByRole("button", { name: "Memory" }).first().click();
  await visible("The server had a problem. Try again in a moment.");
  await noJargon();
  down = false;
  await button("Try again").click();
  await until(async () => !(await body()).includes("The server had a problem"), "the list to load");
});

test("net_request_timeout_gives_plain_error_and_retry", async () => {
  await page.clock.install();
  await signIn("ann-token");
  let hang = true;
  await page.route("**/v1/memory", (r) => {
    if (hang && r.request().method() === "GET") return; // never answered
    return r.continue();
  });
  await page.getByRole("button", { name: "Memory" }).first().click();
  await until(() => mock.log.length > 0, "the app");
  await page.waitForTimeout(300);
  await page.clock.fastForward(31_000);
  await visible("The server took too long to answer. Try again.");
  await noJargon();
  hang = false;
  await button("Try again").click();
  await until(async () => !(await body()).includes("took too long"), "the list to load");
});

test("net_offline_banner_and_plain_error", async () => {
  await signIn("ann-token");
  await ctx.setOffline(true);
  await visible("You're offline. Changes will need a connection.");
  await composer().fill(Q.default);
  await page.keyboard.press("Enter");
  await visible("You're offline. Check your connection and try again.");
  await noJargon();
  await ctx.setOffline(false);
  await until(async () => !(await body()).includes("Changes will need a connection"), "the banner to go");
});

// --- 10: document drafts belong to the person ------------------------------------------------------------------------

test("net_doc_drafts_keyed_by_person_and_cleared_on_sign_out", async () => {
  const id = mock.addDoc({ name: "Plan.md", kind: "markdown", versions: ["# Plan\n\nFirst."], placement: "company" });
  await signIn("ann-token", `/vault/${id}`);
  const ed = page.locator('textarea[aria-label="Document text"]').first();
  await ed.waitFor({ state: "attached" });
  await ed.fill("# Plan\n\nAnn's unsaved words.");
  await visible("Unsaved changes");
  await page.waitForTimeout(400);
  const keys = () => page.evaluate(() => Object.keys(localStorage).filter((k) => k.includes("ko.doc-draft.")));
  const stored = await keys();
  assert.ok(stored.length === 1 && stored[0].includes("person-ann"), `the draft is kept under the person: ${stored}`);
  // Another person on this device (a reload, then Lea) does not see Ann's draft.
  await signIn("lea-token", `/vault/${id}`);
  await page.locator('textarea[aria-label="Document text"]').first().waitFor({ state: "attached" });
  await page.waitForTimeout(400);
  assert.ok(!(await body()).includes("Your unsaved changes from before were kept"), "Lea saw Ann's draft");
  assert.ok(!(await page.locator('textarea[aria-label="Document text"]').first().inputValue()).includes("Ann's unsaved"));
  // Signing out removes every document draft from the device.
  await page.getByRole("button", { name: /^Account menu for/ }).click();
  await page.getByRole("menuitem", { name: "Sign out" }).click();
  await field(page, "Dev token").waitFor({ state: "visible" });
  await until(async () => (await keys()).length === 0, "the drafts to leave the device");
});

// --- 11: on an iPhone -------------------------------------------------------------------------------------------------

test("net_phone_fields_are_16px", async () => {
  const { context, pg } = await phone();
  try {
    await pg.goto(mock.url + "/");
    await field(pg, "Dev token").waitFor({ state: "visible" });
    const size = (label) => field(pg, label).evaluate((el) => parseFloat(getComputedStyle(el).fontSize));
    assert.ok((await size("Dev token")) >= 16, `the sign-in field is ${await size("Dev token")}px`);
    await signIn("ann-token", "/vault", pg);
    const small = await pg.evaluate(() =>
      [...document.querySelectorAll("input, textarea")]
        .filter((el) => el.offsetParent !== null && el.type !== "checkbox" && el.type !== "file")
        .map((el) => [el.getAttribute("aria-label"), parseFloat(getComputedStyle(el).fontSize)])
        .filter(([, px]) => px < 16),
    );
    assert.deepEqual(small, [], `fields under 16px zoom the page on an iPhone: ${JSON.stringify(small)}`);
  } finally {
    await context.close();
  }
});

test("net_phone_tap_targets_are_44", async () => {
  const { context, pg } = await phone();
  try {
    await signIn("ann-token", "/", pg);
    mock.releaseAsk();
    await composer(pg).fill(Q.default);
    await pg.keyboard.press("Enter");
    await visible("Northwind has 42 active customers", pg);
    await pg.waitForTimeout(400);
    const box = async (name) => {
      const b = await pg.getByRole("button", { name, exact: true }).first().boundingBox();
      assert.ok(b, `${name} is not on screen`);
      return b;
    };
    for (const name of ["Conversation menu", "Answer menu", "Share"]) {
      const b = await box(name);
      assert.ok(b.width >= 43.5 && b.height >= 43.5, `${name} is ${b.width}x${b.height}`);
    }
  } finally {
    await context.close();
  }
  // The Members row menu (an admin's list).
  const admin = await phone();
  try {
    await signIn("lea-token", "/settings/members", admin.pg);
    const menu = admin.pg.getByRole("button", { name: /^Actions for / }).first();
    await menu.waitFor({ state: "visible" });
    const b = await menu.boundingBox();
    assert.ok(b.width >= 43.5 && b.height >= 43.5, `the row menu is ${b.width}x${b.height}`);
  } finally {
    await admin.context.close();
  }
});

test("net_keyboard_keeps_save_above_it", async () => {
  const id = mock.addDoc({ name: "Plan.md", kind: "markdown", versions: ["# Plan\n\nFirst."] });
  const { context, pg } = await phone();
  try {
    await signIn("ann-token", `/vault/${id}`, pg);
    await pg.getByText("Version 1", { exact: false }).first().waitFor({ state: "visible" });
    const KB = 336;
    // The on-screen keyboard comes up: the visual viewport is shorter than the page by its height.
    await pg.evaluate((kb) => {
      Object.defineProperty(visualViewport, "height", { configurable: true, get: () => innerHeight - kb });
      visualViewport.dispatchEvent(new Event("resize"));
    }, KB);
    const save = pg.getByRole("button", { name: "Save version", exact: true });
    await save.waitFor({ state: "visible" });
    await pg.waitForTimeout(300);
    const b = await save.boundingBox();
    const h = await pg.evaluate(() => innerHeight);
    assert.ok(b.y + b.height <= h - KB + 1, `Save is under the keyboard: bottom ${b.y + b.height}, keyboard from ${h - KB}`);
    assert.ok(b.y + b.height >= h - KB - 80, `Save is not just above the keyboard: bottom ${b.y + b.height}`);
    assert.equal(await save.count(), 1, "Save shows twice");
    // The keyboard goes down: Save is back in its place.
    await pg.evaluate(() => {
      Object.defineProperty(visualViewport, "height", { configurable: true, get: () => innerHeight });
      visualViewport.dispatchEvent(new Event("resize"));
    });
    await pg.getByRole("toolbar", { name: "Save a version" }).waitFor({ state: "detached" });
    assert.equal(await save.count(), 1);
  } finally {
    await context.close();
  }
});
