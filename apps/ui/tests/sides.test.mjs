// Spec 0232: side chats on the Ask screen, against the mock API (whose /sides and /bring-back routes have the shapes of
// spec 0231). Run with `node tests/run.mjs` (the app must be built first).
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
  // While these tests are new: the page's errors, printed when a test fails.
  pageErrors = [];
  page.on("pageerror", (e) => pageErrors.push(`pageerror: ${e.message}`));
  page.on("console", (m) => { if (m.type() === "error") pageErrors.push(`console: ${m.text()}`); });
});
afterEach(async (t) => {
  // While these tests are new: what the page showed at the end of each, uploaded with the screenshots.
  await page.screenshot({ path: path.join(shotDir, `debug-sides-${t.name}.png`) }).catch(() => undefined);
  const body = await page.evaluate(() => document.body.innerText).catch(() => "(no page)");
  console.error(`--- ${t.name}\nurl: ${page.url()}\nerrors: ${pageErrors.join(" | ") || "none"}\npage text: ${body.replace(/\s+/g, " ").slice(0, 1500)}`);
  await ctx.close();
});

let pageErrors = [];
const text = (t, pg = page) => pg.getByText(t, { exact: false }).first();
const visible = async (t, pg = page) => text(t, pg).waitFor({ state: "visible" });
const field = (pg, label) => pg.locator(`input[aria-label="${label}"], textarea[aria-label="${label}"]`);
const composer = (pg = page) => field(pg, "Question");
const sideComposer = (pg = page) => field(pg, "Side chat question");
const button = (name, pg = page) => pg.getByRole("button", { name, exact: true });
const menuItem = (name, pg = page) => pg.locator(`[role^="menuitem"][aria-label="${name}"]`);
/** The side chat: the pane beside the chat, or the phone's sheet. */
const panel = (pg = page) => pg.getByRole("region", { name: "Side chat", exact: true });
const inPanel = (t, pg = page) => panel(pg).getByText(t, { exact: false }).first();
const fromSide = (pg = page) => pg.getByRole("group", { name: "From a side chat", exact: true });
const threadPath = (pg = page) => new URL(pg.url()).pathname;
const sideParam = (pg = page) => new URL(pg.url()).searchParams.get("side");
const sideCalls = () => mock.log.filter((r) => r.method === "POST" && /^\/v1\/threads\/[^/]+\/sides$/.test(r.path));
const bringCalls = () => mock.log.filter((r) => r.method === "POST" && /^\/v1\/threads\/[^/]+\/bring-back$/.test(r.path));
const askPaths = () => mock.log.filter((r) => r.method === "POST" && /^\/v1\/threads\/[^/]+\/ask$/.test(r.path));
const stopPaths = () => mock.log.filter((r) => r.method === "POST" && /^\/v1\/threads\/[^/]+\/stop$/.test(r.path));
const runOf = (message) => mock.runs.find((r) => r.message === message);
const threadOf = (id) => mock.state.threads.find((t) => t.id === id);
const sidesOf = (parent) => mock.state.threads.filter((t) => t.origin?.kind === "side" && t.origin.parent === parent);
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
/** Brings an element to the middle of its scroller (the docked composer covers the bottom of the thread). */
const centre = (loc) => loc.evaluate((el) => el.scrollIntoView({ block: "center" }));
/** Opens the "More actions" menu of the `n`th turn that has one and picks `item`. */
async function turnAction(n, item, pg = page) {
  const more = button("More actions", pg).nth(n);
  await more.waitFor({ state: "visible" });
  await centre(more);
  await more.click();
  await menuItem(item, pg).waitFor({ state: "visible" });
  await menuItem(item, pg).click();
}
async function askInSide(q, pg = page) {
  await sideComposer(pg).fill(q);
  await sideComposer(pg).press("Enter");
}
/** A side chat on Contoso's payment terms (the second turn of t-contoso), with one answered question. */
function seedSide(opts = {}) {
  return mock.addSide({ id: "t-side-1", parent: "t-contoso", at: 1, turns: [{ question: Q.default }], ...opts });
}

// --- Open, ask, answer --------------------------------------------------------------------------------------------------

test("ui_side_chat_opens_on_a_turn_and_answers", async () => {
  mock.releaseAsk();
  await signIn("ann-token", "/t/t-contoso");
  await visible("Contoso has been a customer since 2019");
  const parent = threadOf("t-contoso");
  // Side chat is in the turn's More actions; the panel opens at once, before anything is made on the server.
  await turnAction(1, "Side chat");
  await panel().waitFor({ state: "visible" });
  await inPanel(Q.payment).waitFor({ state: "visible" });
  await inPanel("Contoso pays net 30").waitFor({ state: "visible" });
  assert.equal(sideCalls().length, 0, "a side chat was made before its first question");
  assert.equal(sideParam(), null, "an unasked side chat has an address");
  // Beside the chat on a desktop, with the document panel's width rules.
  const box = await panel().boundingBox();
  const ask = await composer().boundingBox();
  assert.ok(box.width >= 340, `the panel is ${box.width} wide`);
  assert.ok(box.x >= ask.x + ask.width - 1, "the panel is not beside the conversation");
  // Bring back waits for an answer.
  assert.equal(await button("Bring back to the main chat").isDisabled(), true, "Bring back is on before any answer");
  // The first question makes the side chat on that turn, and asks in it.
  await askInSide(Q.default);
  await until(() => sideCalls().length === 1, "the side chat to be made");
  assert.deepEqual(sideCalls()[0].body, { turn: parent.turns[1].id });
  assert.equal(sideCalls()[0].path, "/v1/threads/t-contoso/sides");
  const id = sidesOf("t-contoso")[0].id;
  await until(() => sideParam() === id, "the side chat's address");
  assert.equal(threadPath(), "/t/t-contoso");
  await inPanel("Northwind has 42 active customers").waitFor({ state: "visible" });
  assert.deepEqual(askPaths().map((r) => r.path), [`/v1/threads/${id}/ask`]);
  // The main conversation is as it was: no new turn, its own composer empty.
  assert.equal(parent.turns.length, 3);
  assert.equal(await composer().inputValue(), "");
  assert.equal(threadOf(id).turns.length, 1);
  await until(async () => !(await button("Bring back to the main chat").isDisabled()), "Bring back to be offered");
  // The side chat does not show among the conversations.
  assert.equal(await button(`Recent: ${Q.default}`).count(), 0, "the side chat is listed");
  // Closing the panel takes the side chat out of the address.
  await button("Close side chat").click();
  await panel().waitFor({ state: "hidden" });
  await until(() => sideParam() === null, "the address without the side chat");
  assert.equal(threadPath(), "/t/t-contoso");
});

// --- The chip under the turn --------------------------------------------------------------------------------------------

test("ui_side_chip_shows_count_and_reopens", async () => {
  mock.releaseAsk();
  seedSide();
  await signIn("ann-token", "/t/t-contoso");
  await visible("Contoso has been a customer since 2019");
  // One chip, under the turn the side chat is on.
  const chip = button("Side chat · 1");
  await chip.waitFor({ state: "visible" });
  assert.equal(await button(/^Side chat/).count(), 1);
  await chip.click();
  await until(() => sideParam() === "t-side-1", "the side chat's address");
  await inPanel(Q.default).waitFor({ state: "visible" });
  await inPanel("Northwind has 42 active customers").waitFor({ state: "visible" });
  // A second question: the chip counts it.
  await askInSide(Q.unanswered);
  await inPanel("I couldn't answer that from what's recorded").waitFor({ state: "visible" });
  await button("Side chat · 2").waitFor({ state: "visible" });
  // Closed, the chip stays and opens it again.
  await button("Close side chat").click();
  await panel().waitFor({ state: "hidden" });
  await button("Side chat · 2").click();
  await until(() => sideParam() === "t-side-1", "the side chat's address again");
  await inPanel("I couldn't answer that from what's recorded").waitFor({ state: "visible" });
  await button("Close side chat").click();
  await panel().waitFor({ state: "hidden" });
  // Side chat in the menu of a turn that has one opens that one; no second side chat is made.
  await turnAction(1, "Side chat");
  await until(() => sideParam() === "t-side-1", "the existing side chat");
  assert.equal(sideCalls().length, 0);
  assert.equal(sidesOf("t-contoso").length, 1);
});

// --- Its answer is a run -------------------------------------------------------------------------------------------------

test("ui_side_answer_keeps_running_when_closed", async () => {
  mock.releaseAsk();
  mock.holdRuns();
  await signIn("ann-token", "/t/t-contoso");
  await visible("Contoso has been a customer since 2019");
  await turnAction(1, "Side chat");
  await askInSide(Q.default);
  await until(() => runOf(Q.default)?.state === "working", "the side chat's run");
  const id = runOf(Q.default).thread;
  assert.equal(threadOf(id).origin.kind, "side");
  // Answering: the panel has Stop, and the chip under the turn says so.
  await button("Side chat, answering").waitFor({ state: "visible" });
  // Closed while it answers: nothing is stopped, and the stream is kept.
  await button("Close side chat").click();
  await panel().waitFor({ state: "hidden" });
  await page.waitForTimeout(300);
  assert.equal(stopPaths().length, 0, "closing the panel stopped the answer");
  assert.equal(mock.aborted, 0, "closing the panel closed the stream");
  assert.equal(runOf(Q.default).state, "working");
  await button("Side chat, answering").waitFor({ state: "visible" });
  // The main conversation can be asked in meanwhile.
  assert.equal(await composer().isDisabled(), false);
  mock.releaseRuns();
  await until(() => runOf(Q.default).state === "done", "the answer to finish");
  assert.equal(threadOf(id).turns.length, 1, "the answer was not stored");
  await button("Side chat · 1").waitFor({ state: "visible" });
  await button("Side chat · 1").click();
  await inPanel("Northwind has 42 active customers").waitFor({ state: "visible" });
  assert.equal(askPaths().length, 1, "the question was asked again");
  assert.equal(await inPanel("You stopped this answer.").count(), 0);
});

// --- Bring back ----------------------------------------------------------------------------------------------------------

test("ui_bring_back_posts_a_card_in_the_main_chat", async () => {
  seedSide();
  await signIn("ann-token", "/t/t-contoso");
  await visible("Contoso has been a customer since 2019");
  // A new side chat, unasked, has nothing to bring back.
  await turnAction(0, "Side chat");
  await panel().waitFor({ state: "visible" });
  assert.equal(await button("Bring back to the main chat").isDisabled(), true);
  await button("Close side chat").click();
  await panel().waitFor({ state: "hidden" });
  // One with an answer brings back a summary into the main conversation; the panel stays open.
  await button("Side chat · 1").click();
  await inPanel("Northwind has 42 active customers").waitFor({ state: "visible" });
  await button("Bring back to the main chat").click();
  await until(() => bringCalls().length === 1, "the bring-back request");
  assert.equal(bringCalls()[0].path, "/v1/threads/t-side-1/bring-back");
  await inPanel("Brought back to the main chat.").waitFor({ state: "visible" });
  await fromSide().waitFor({ state: "visible" });
  await fromSide().getByText("In a side chat about").first().waitFor({ state: "visible" });
  assert.equal(await panel().getByRole("group", { name: "From a side chat" }).count(), 0, "the card is in the side chat");
  assert.equal(await panel().isVisible(), true, "Bring back closed the panel");
  assert.equal(threadOf("t-contoso").turns.length, 4);
  // The card opens the side chat it came from.
  await button("Close side chat").click();
  await panel().waitFor({ state: "hidden" });
  await centre(fromSide());
  await fromSide().getByRole("button", { name: "Open side chat", exact: true }).click();
  await until(() => sideParam() === "t-side-1", "the side chat from the card");
  await inPanel("Northwind has 42 active customers").waitFor({ state: "visible" });
  // The card is stored: it is there after a reload.
  await page.goto(mock.url + "/t/t-contoso");
  await fromSide().waitFor({ state: "visible" });
  await fromSide().getByText("In a side chat about").first().waitFor({ state: "visible" });
});

// --- The address ---------------------------------------------------------------------------------------------------------

test("ui_side_address_survives_reload", async () => {
  mock.releaseAsk();
  await signIn("ann-token", "/t/t-contoso");
  await visible("Contoso has been a customer since 2019");
  await turnAction(1, "Side chat");
  await askInSide(Q.default);
  await inPanel("Northwind has 42 active customers").waitFor({ state: "visible" });
  const id = sidesOf("t-contoso")[0].id;
  await until(() => sideParam() === id, "the side chat's address");
  // A reload opens the conversation with the side chat beside it.
  await page.reload();
  await visible("Contoso has been a customer since 2019");
  await panel().waitFor({ state: "visible" });
  await inPanel(Q.payment).waitFor({ state: "visible" });
  await inPanel("Northwind has 42 active customers").waitFor({ state: "visible" });
  assert.equal(threadPath(), "/t/t-contoso");
  assert.equal(sideParam(), id);
  // The side chat's own address opens its main conversation with the side chat beside it.
  await page.goto(`${mock.url}/t/${id}`);
  await until(() => threadPath() === "/t/t-contoso" && sideParam() === id, "the main conversation's address");
  await visible("Contoso has been a customer since 2019");
  await inPanel("Northwind has 42 active customers").waitFor({ state: "visible" });
  // One that is gone says so in the panel.
  await page.goto(`${mock.url}/t/t-contoso?side=t-gone`);
  await visible("Contoso has been a customer since 2019");
  await inPanel("This side chat isn't available").waitFor({ state: "visible" });
});

// --- Viewers -------------------------------------------------------------------------------------------------------------

test("ui_viewer_reads_side_but_cannot_ask", async () => {
  // Ann is a viewer of Ben's Meridian conversation, where Ben has a side chat.
  mock.addSide({ id: "t-side-m", parent: "t-meridian", at: 0, owner: "person-ben", turns: [{ question: Q.default }] });
  await signIn("ann-token", "/t/t-meridian");
  await visible("Meridian's renewal is due on 31 January");
  // A viewer sees the chip, but More actions offers no Side chat.
  await button("Side chat · 1").waitFor({ state: "visible" });
  const more = button("More actions").first();
  if ((await more.count()) > 0) {
    await centre(more);
    await more.click();
    await menuItem("Branch from here").waitFor({ state: "visible" });
    assert.equal(await menuItem("Side chat").count(), 0, "a viewer is offered Side chat");
    await page.keyboard.press("Escape");
  }
  // The side chat reads; there is no composer and no Bring back.
  await button("Side chat · 1").click();
  await until(() => sideParam() === "t-side-m", "the side chat's address");
  await inPanel("Northwind has 42 active customers").waitFor({ state: "visible" });
  await inPanel("When does the Meridian renewal fall due").waitFor({ state: "visible" });
  await inPanel("You can read this side chat but not ask in it.").waitFor({ state: "visible" });
  assert.equal(await sideComposer().count(), 0, "a viewer can ask in the side chat");
  assert.equal(await button("Bring back to the main chat").count(), 0, "a viewer can bring the side chat back");
  assert.equal(sideCalls().length, 0);
});

// --- Phone, light and dark -----------------------------------------------------------------------------------------------

test("ui_sides_phone_light_and_dark_screens", async () => {
  const shot = (pg, name) => pg.screenshot({ path: path.join(shotDir, name) });
  const big = async (loc, what) => {
    const b = await loc.boundingBox();
    assert.ok(b, `${what} is not on screen`);
    assert.ok(b.width >= 43.5 && b.height >= 43.5, `${what} is ${b.width}x${b.height}, under 44 points`);
  };
  for (const scheme of ["light", "dark"]) {
    mock.reset();
    seedSide();
    const context = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 3, isMobile: true, hasTouch: true, colorScheme: scheme });
    await forceNarrowMeasure(context);
    const pg = await context.newPage();
    pg.setDefaultTimeout(LONG);
    const where = (what) => `${what}, phone, ${scheme}`;
    try {
      await signIn("ann-token", "/t/t-contoso", pg);
      await visible("Contoso has been a customer since 2019", pg);
      await pg.waitForTimeout(500);
      // The chip under the turn.
      const chip = button("Side chat · 1", pg);
      await centre(chip);
      await pg.waitForTimeout(300);
      await big(chip, "the side chat chip");
      await shot(pg, `sides-chip-phone-${scheme}.png`);
      await assertNoOverflow(pg, where("chip"));
      // The turn's menu.
      const more = button("More actions", pg).first();
      await centre(more);
      await more.click();
      await menuItem("Side chat", pg).waitFor({ state: "visible" });
      await pg.waitForTimeout(300);
      await big(menuItem("Side chat", pg), "Side chat in the menu");
      await shot(pg, `sides-menu-phone-${scheme}.png`);
      // A new side chat: a full-height sheet.
      await menuItem("Side chat", pg).click();
      await panel(pg).waitFor({ state: "visible" });
      await pg.waitForTimeout(600);
      const sheet = await panel(pg).boundingBox();
      assert.ok(sheet.height >= 800 && sheet.width >= 380, `the side chat sheet is ${sheet.width}x${sheet.height}`);
      await big(button("Close side chat", pg), "Close side chat");
      await big(button("Bring back to the main chat", pg), "Bring back");
      await shot(pg, `sides-new-phone-${scheme}.png`);
      await assertNoOverflow(pg, where("new side chat"));
      await button("Close side chat", pg).click();
      await panel(pg).waitFor({ state: "hidden" });
      // The side chat with its answer.
      await centre(chip);
      await chip.click();
      await inPanel("Northwind has 42 active customers", pg).waitFor({ state: "visible" });
      await pg.waitForTimeout(600);
      await big(button("Close side chat", pg), "Close side chat");
      await big(button("Bring back to the main chat", pg), "Bring back");
      await shot(pg, `sides-panel-phone-${scheme}.png`);
      await assertNoOverflow(pg, where("side chat"));
      // Brought back: the card in the main conversation.
      await button("Bring back to the main chat", pg).click();
      await inPanel("Brought back to the main chat.", pg).waitFor({ state: "visible" });
      await button("Close side chat", pg).click();
      await panel(pg).waitFor({ state: "hidden" });
      const card = fromSide(pg);
      await card.waitFor({ state: "visible" });
      await centre(card);
      await pg.waitForTimeout(400);
      await big(card.getByRole("button", { name: "Open side chat", exact: true }), "Open side chat");
      await shot(pg, `sides-card-phone-${scheme}.png`);
      await assertNoOverflow(pg, where("brought back"));
    } finally {
      await context.close();
    }
  }
});
