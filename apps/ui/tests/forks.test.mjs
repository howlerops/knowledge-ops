// Spec 0228: Branch from here, New chat from here and Edit a question, against the mock API (whose
// POST /v1/threads/{id}/fork has the shapes of spec 0227). Run with `node tests/run.mjs` (the app must be built first).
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
const body = (pg = page) => pg.evaluate(() => document.body.innerText);
const field = (pg, label) => pg.locator(`input[aria-label="${label}"], textarea[aria-label="${label}"]`);
const composer = (pg = page) => field(pg, "Question");
const button = (name, pg = page) => pg.getByRole("button", { name, exact: true });
const menuItem = (name, pg = page) => pg.locator(`[role^="menuitem"][aria-label="${name}"]`);
const recent = (title, pg = page) => button(`Recent: ${title}`, pg);
const threadPath = (pg = page) => new URL(pg.url()).pathname;
const forkCalls = () => mock.log.filter((r) => r.method === "POST" && /^\/v1\/threads\/[^/]+\/fork$/.test(r.path));
const askPaths = () => mock.log.filter((r) => r.method === "POST" && /^\/v1\/threads\/[^/]+\/ask$/.test(r.path));
const threadOf = (id) => mock.state.threads.find((t) => t.id === id);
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
/** Waits until the address is a thread other than `from`, and returns its id. */
async function newThreadPath(from, pg = page) {
  await until(() => /^\/t\/t-/.test(threadPath(pg)) && threadPath(pg) !== `/t/${from}`, "the new thread's address", pg);
  return decodeURIComponent(threadPath(pg).slice(3));
}
/** A fork the tests add directly, as the server would have stored it. */
function seedFork({ id, parent, kind, title = "", minutesAgo = 5, owner = "person-ann", carried = null, copy = true }) {
  const p = threadOf(parent);
  const at = p ? p.turns[0] : { id: "turn-gone", index: 0 };
  const updated = new Date(Date.now() - minutesAgo * 60000).toISOString();
  const turns = kind === "branch" && copy && p ? [{ ...p.turns[0], id: `turn-copy-${id}`, index: 0, capture: null, rating: null }] : [];
  mock.state.threads.push({
    id, title, owner, members: {}, turns, updated, created: updated,
    carried: kind === "split" ? (carried ?? "The conversation was about Contoso's payment terms.") : null,
    origin: { kind, parent, turn: at.id, at_index: at.index },
  });
}

// --- 1, 2, 5: Branch from here ------------------------------------------------------------------------------------------

test("ui_branch_from_here_opens_a_branch_with_the_turns_up_to_it", async () => {
  await signIn("ann-token", "/t/t-contoso");
  await visible("Contoso has been a customer since 2019");
  // Every finished turn has More actions: two answers and the statement.
  await until(async () => (await button("More actions").count()) === 3, "a More actions button on each finished turn");
  const parent = threadOf("t-contoso");
  await turnAction(1, "Branch from here");
  await until(() => forkCalls().length === 1, "the fork request");
  assert.deepEqual(forkCalls()[0].body, { turn: parent.turns[1].id, mode: "branch" });
  assert.equal(forkCalls()[0].path, "/v1/threads/t-contoso/fork");
  const id = await newThreadPath("t-contoso");
  // The branch is read from the server: the turns up to the chosen one, and not the one after it.
  await until(() => mock.log.some((r) => r.method === "GET" && r.path === `/v1/threads/${id}`), "the branch to be read from the server");
  await visible("Contoso has been a customer since 2019");
  await visible("The signed supply agreement is the more reliable record");
  assert.ok(!(await body()).includes("rebate threshold is now 50,000"), "the turn after the chosen one was copied");
  assert.equal(threadOf(id).turns.length, 2);
  // It says where it came from, and is named after it until its first question.
  await visible("Branched from");
  await button("Open Contoso renewal terms").waitFor({ state: "visible" });
  await visible("Branch of Contoso renewal terms");
  await recent("Branch of Contoso renewal terms").waitFor({ state: "visible" });
  // Nothing was left out, so there is no note about it.
  assert.ok(!(await body()).includes("weren't copied") && !(await body()).includes("wasn't copied"));
  // Its own composer: the branch is the person's own.
  await composer().waitFor({ state: "visible" });
});

test("ui_branch_leaves_the_original_unchanged", async () => {
  await signIn("ann-token", "/t/t-contoso");
  await visible("Contoso has been a customer since 2019");
  const before = threadOf("t-contoso").turns.map((t) => [t.id, t.message]);
  await turnAction(0, "Branch from here");
  const id = await newThreadPath("t-contoso");
  await visible("Branched from");
  mock.releaseAsk();
  await composer().fill(Q.followUp);
  await page.keyboard.press("Enter");
  await visible("Contoso earns a 3% volume rebate");
  assert.equal(askPaths().at(-1).path, `/v1/threads/${id}/ask`, "the question went to the original");
  assert.deepEqual(threadOf("t-contoso").turns.map((t) => [t.id, t.message]), before, "the original changed");
  // Back in the original: all of it, and none of the branch's new turn.
  await button("Open Contoso renewal terms").click();
  await until(() => threadPath() === "/t/t-contoso", "the original's address");
  await visible("rebate threshold is now 50,000");
  assert.ok(!(await body()).includes("Contoso earns a 3% volume rebate"), "the branch's answer shows in the original");
  // The original lists its branch.
  await button("Conversation menu").click();
  await menuItem("Branches (1)").waitFor({ state: "visible" });
});

// --- 3: New chat from here ---------------------------------------------------------------------------------------------

test("ui_new_chat_from_here_shows_the_carried_summary", async () => {
  await signIn("ann-token", "/t/t-contoso");
  await visible("Contoso has been a customer since 2019");
  const parent = threadOf("t-contoso");
  await turnAction(1, "New chat from here");
  await until(() => forkCalls().length === 1, "the fork request");
  assert.deepEqual(forkCalls()[0].body, { turn: parent.turns[1].id, mode: "split" });
  const id = await newThreadPath("t-contoso");
  // Empty, with the summary above the composer's empty state.
  await visible("Carried over");
  await visible("Starts from a summary of Contoso renewal terms");
  await visible("The conversation so far was about");
  await visible("New chat from");
  await visible("From Contoso renewal terms");
  await composer().waitFor({ state: "visible" });
  assert.ok(!(await body()).includes("Contoso has been a customer since 2019"), "a new chat copied the turns");
  assert.equal(threadOf(id).turns.length, 0);
  // Collapsed to three lines, with Show more.
  await button("Show more of the summary").click();
  await button("Show less of the summary").waitFor({ state: "visible" });
  // The first question goes to the new chat, and the card gives way to the conversation.
  mock.releaseAsk();
  await composer().fill(Q.default);
  await page.keyboard.press("Enter");
  await visible("Northwind has 42 active customers");
  assert.equal(askPaths().at(-1).path, `/v1/threads/${id}/ask`);
  await text("Carried over").waitFor({ state: "hidden" });
});

test("ui_nothing_to_carry_says_so", async () => {
  await signIn("ann-token", "/t/t-contoso");
  await visible("Contoso has been a customer since 2019");
  mock.state.forkNothing = true;
  await turnAction(1, "New chat from here");
  await visible("There's nothing here you can carry over.");
  assert.equal(threadPath(), "/t/t-contoso", "it moved to another conversation");
  // A fork that fails for another reason says so in plain words, under the turn.
  mock.state.forkNothing = false;
  await page.route("**/v1/threads/t-contoso/fork", (r) =>
    r.fulfill({ status: 500, contentType: "application/json", body: JSON.stringify({ error: "boom", code: "internal" }) }));
  await turnAction(1, "Branch from here");
  await visible("Couldn't branch. Try again.");
  assert.equal(threadPath(), "/t/t-contoso");
  assert.ok(!(await body()).includes("boom"), "the server's words reached the person");
});

// --- 4: Edit ---------------------------------------------------------------------------------------------------------

test("ui_edit_asks_in_a_branch_and_keeps_the_original", async () => {
  await signIn("ann-token", "/t/t-contoso");
  await visible("Contoso has been a customer since 2019");
  mock.releaseAsk();
  const parent = threadOf("t-contoso");
  const before = parent.turns.map((t) => [t.id, t.message]);
  const edit = button("Edit question").nth(1);
  await centre(edit);
  // Cancel puts the question back as it was.
  await edit.click();
  await field(page, "Edited question").waitFor({ state: "visible" });
  assert.equal(await field(page, "Edited question").inputValue(), Q.payment);
  await button("Cancel editing").click();
  await field(page, "Edited question").waitFor({ state: "detached" });
  // An empty question cannot be asked.
  await centre(edit);
  await edit.click();
  await field(page, "Edited question").fill("   ");
  assert.equal(await button("Ask in a branch").isDisabled(), true);
  const edited = "What are Contoso's delivery days?";
  await field(page, "Edited question").fill(edited);
  await button("Ask in a branch").click();
  // A branch at the turn before it, then the edited question asked there.
  await until(() => forkCalls().length === 1, "the fork request");
  assert.deepEqual(forkCalls()[0].body, { turn: parent.turns[0].id, mode: "branch" });
  const id = await newThreadPath("t-contoso");
  await until(() => askPaths().length === 1, "the edited question");
  assert.equal(askPaths()[0].path, `/v1/threads/${id}/ask`);
  assert.equal(askPaths()[0].body.message, edited);
  await visible(edited);
  await visible("Branched from");
  await until(() => threadOf(id).turns.length === 2, "the branch to hold the copy and the edited question");
  assert.equal(threadOf(id).turns[1].message, edited);
  assert.deepEqual(threadOf("t-contoso").turns.map((t) => [t.id, t.message]), before, "the original changed");
});

test("ui_edit_of_the_first_question_starts_a_new_chat", async () => {
  await signIn("ann-token", "/t/t-contoso");
  await visible("Contoso has been a customer since 2019");
  mock.releaseAsk();
  const before = threadOf("t-contoso").turns.map((t) => [t.id, t.message]);
  const edit = button("Edit question").first();
  await centre(edit);
  await edit.click();
  const edited = "What do we know about Contoso's contacts?";
  await field(page, "Edited question").fill(edited);
  await button("Ask in a branch").click();
  // Nothing comes before the first question: no fork, a new empty conversation with the question.
  await until(() => askPaths().length === 1, "the edited question");
  assert.equal(forkCalls().length, 0, "a fork was made for the first question");
  assert.equal(askPaths()[0].body.message, edited);
  const id = await newThreadPath("t-contoso");
  assert.equal(askPaths()[0].path, `/v1/threads/${id}/ask`);
  assert.equal(threadOf(id).origin, undefined, "the new conversation claims an origin");
  await visible(edited);
  assert.ok(!(await body()).includes("Branched from"));
  assert.deepEqual(threadOf("t-contoso").turns.map((t) => [t.id, t.message]), before, "the original changed");
});

// --- 5: the origin line ------------------------------------------------------------------------------------------------

test("ui_origin_line_links_to_the_parent", async () => {
  seedFork({ id: "t-branch", parent: "t-contoso", kind: "branch" });
  seedFork({ id: "t-split", parent: "t-contoso", kind: "split", minutesAgo: 6 });
  seedFork({ id: "t-orphan", parent: "t-gone", kind: "branch", minutesAgo: 7, copy: false });
  mock.state.threads.find((t) => t.id === "t-orphan").turns = [{ ...threadOf("t-onboarding").turns[0], id: "turn-orphan", index: 0 }];
  await signIn("ann-token", "/t/t-branch");
  await visible("Contoso has been a customer since 2019");
  await visible("Branched from");
  await visible("Branch of Contoso renewal terms");
  await button("Open Contoso renewal terms").click();
  await until(() => threadPath() === "/t/t-contoso", "the parent's address");
  await visible("rebate threshold is now 50,000");
  // A new chat says so.
  await recent("From Contoso renewal terms").click();
  await until(() => threadPath() === "/t/t-split", "the new chat's address");
  await visible("New chat from");
  await button("Open Contoso renewal terms").waitFor({ state: "visible" });
  // A parent the person cannot open (here: deleted) is named as such, with no link.
  await recent("Branch of another conversation").click();
  await until(() => threadPath() === "/t/t-orphan", "the orphan's address");
  await visible("Branched from a conversation you can't open");
  await visible("Northwind has 42 active customers");
  assert.equal(await page.getByRole("button", { name: /can't open/ }).count(), 0, "a link to a conversation that cannot be opened");
  assert.equal(await button("Open Contoso renewal terms").count(), 0, "the origin line of another fork stayed");
});

// --- 6: Branches -------------------------------------------------------------------------------------------------------

test("ui_branches_menu_lists_forks", async () => {
  seedFork({ id: "t-old", parent: "t-contoso", kind: "branch", title: "Older branch", minutesAgo: 60 });
  seedFork({ id: "t-new", parent: "t-contoso", kind: "split", title: "Newer chat", minutesAgo: 2 });
  await signIn("ann-token", "/t/t-contoso");
  await visible("Contoso has been a customer since 2019");
  await button("Conversation menu").click();
  await menuItem("Branches (2)").click();
  const older = button("Open Older branch");
  const newer = button("Open Newer chat");
  await older.waitFor({ state: "visible" });
  await newer.waitFor({ state: "visible" });
  // Newest first, each saying which kind it is.
  assert.ok((await newer.boundingBox()).y < (await older.boundingBox()).y, "the newest is not first");
  assert.equal(await older.getAttribute("aria-description"), "Branch");
  assert.equal(await newer.getAttribute("aria-description"), "New chat from another");
  await older.click();
  await until(() => threadPath() === "/t/t-old", "the branch's address");
  await visible("Branched from");
  // A conversation with no branches has no Branches item.
  await recent("How we onboard new customers").click();
  await visible("Northwind has 42 active customers");
  await button("Conversation menu").click();
  await page.locator('[role^="menuitem"]', { hasText: "Rename" }).waitFor({ state: "visible" });
  assert.equal(await page.locator('[role^="menuitem"][aria-label^="Branches"]').count(), 0);
  await page.keyboard.press("Escape");
  // A viewer who branched sees their branch from the conversation they view, with nothing else in the menu.
  seedFork({ id: "t-mine", parent: "t-meridian", kind: "branch", title: "My Meridian branch", minutesAgo: 1 });
  await recent("Meridian renewal pricing").click();
  await visible("Meridian's renewal is due on 31 January");
  await button("Conversation menu").click();
  await menuItem("Branches (1)").waitFor({ state: "visible" });
  assert.equal(await page.locator('[role^="menuitem"]', { hasText: "Rename" }).count(), 0, "a viewer is offered Rename");
});

// --- 7: Recent ---------------------------------------------------------------------------------------------------------

test("ui_recent_marks_forks", async () => {
  seedFork({ id: "t-branch", parent: "t-contoso", kind: "branch" });
  seedFork({ id: "t-split", parent: "t-contoso", kind: "split", title: "Contoso next steps", minutesAgo: 6 });
  await signIn("ann-token");
  const branch = recent("Branch of Contoso renewal terms");
  const split = recent("Contoso next steps");
  await branch.waitFor({ state: "visible" });
  await split.waitFor({ state: "visible" });
  assert.equal(await branch.getAttribute("aria-description"), "Branch");
  assert.equal(await split.getAttribute("aria-description"), "New chat from another");
  // Nothing else changes: an ordinary row has no mark, a shared one keeps its own.
  assert.equal((await recent("Frozen range suppliers").getAttribute("aria-description")) ?? "", "");
  assert.match((await recent("Meridian renewal pricing").getAttribute("aria-description")) ?? "", /^Shared/);
  // Once its first question names it, a branch is listed by that name.
  await branch.click();
  await visible("Branched from");
  mock.releaseAsk();
  await composer().fill(Q.followUp);
  await page.keyboard.press("Enter");
  await visible("Contoso earns a 3% volume rebate");
  await recent(Q.followUp).waitFor({ state: "visible" });
  assert.equal(await recent(Q.followUp).getAttribute("aria-description"), "Branch");
});

// --- 1: a viewer -------------------------------------------------------------------------------------------------------

test("ui_viewer_can_branch", async () => {
  await signIn("ann-token", "/t/t-meridian");
  await visible("Meridian's renewal is due on 31 January");
  await visible("You can read this conversation but not ask in it.");
  // Two finished turns Ann can see; the hidden one has none.
  await until(async () => (await button("More actions").count()) === 2, "More actions on the visible turns");
  const parent = threadOf("t-meridian");
  await turnAction(1, "Branch from here");
  await until(() => forkCalls().length === 1, "the fork request");
  assert.deepEqual(forkCalls()[0].body, { turn: parent.turns[2].id, mode: "branch" });
  const id = await newThreadPath("t-meridian");
  // Hers, private, with the turn she could not see left out and said once.
  assert.equal(threadOf(id).owner, "person-ann");
  assert.deepEqual(threadOf(id).members, {});
  await visible("1 earlier message you can't see wasn't copied.");
  await visible("Meridian takes deliveries on Tuesdays and Fridays");
  assert.ok(!(await body()).includes("9% rebate"), "a hidden answer was copied");
  await composer().waitFor({ state: "visible" });
  await visible("Branched from");
  // The note is shown once: not after going elsewhere and coming back.
  await recent("Contoso renewal terms").click();
  await visible("Contoso has been a customer since 2019");
  await recent("Branch of Meridian renewal pricing").click();
  await visible("Meridian takes deliveries on Tuesdays and Fridays");
  assert.ok(!(await body()).includes("wasn't copied"), "the note came back");
});

// --- Phone, light and dark ---------------------------------------------------------------------------------------------

test("ui_forks_phone_light_and_dark_screens", async () => {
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
      await signIn("ann-token", "/t/t-contoso", pg);
      await visible("Contoso has been a customer since 2019", pg);
      await pg.waitForTimeout(500);
      // The turn's actions and Edit are 44-point targets, and Edit is always there on a phone.
      await big(button("More actions", pg).nth(1), "More actions");
      const edit = button("Edit question", pg).nth(1);
      await big(edit, "Edit question");
      assert.equal(await edit.evaluate((el) => getComputedStyle(el).opacity), "1", "Edit is hidden on a phone");
      // Editing a question.
      await centre(edit);
      await edit.click();
      await field(pg, "Edited question").waitFor({ state: "visible" });
      await pg.waitForTimeout(400);
      await shot(pg, `forks-edit-phone-${scheme}.png`);
      await assertNoOverflow(pg, where("edit"));
      await button("Cancel editing", pg).click();
      // The turn's menu.
      const more = button("More actions", pg).nth(1);
      await centre(more);
      await more.click();
      await menuItem("Branch from here", pg).waitFor({ state: "visible" });
      await pg.waitForTimeout(300);
      await shot(pg, `forks-menu-phone-${scheme}.png`);
      for (const item of ["Branch from here", "New chat from here"]) await big(menuItem(item, pg), item);
      await menuItem("Branch from here", pg).click();
      await newThreadPath("t-contoso", pg);
      await visible("Branched from", pg);
      await visible("The signed supply agreement is the more reliable record", pg);
      await pg.waitForTimeout(600);
      await big(button("Open Contoso renewal terms", pg), "the link to the original");
      await shot(pg, `forks-branch-phone-${scheme}.png`);
      await assertNoOverflow(pg, where("branch"));
      // A new chat from here, with its carried summary.
      await button("Open Contoso renewal terms", pg).click();
      await until(() => threadPath(pg) === "/t/t-contoso", "the original", pg);
      await visible("Contoso has been a customer since 2019", pg);
      await turnAction(0, "New chat from here", pg);
      await visible("Carried over", pg);
      await pg.waitForTimeout(600);
      await big(button("Show more of the summary", pg), "Show more");
      await shot(pg, `forks-new-chat-phone-${scheme}.png`);
      await assertNoOverflow(pg, where("new chat"));
      // The original's branches, as a sheet.
      await button("Open Contoso renewal terms", pg).click();
      await until(() => threadPath(pg) === "/t/t-contoso", "the original", pg);
      await visible("Contoso has been a customer since 2019", pg);
      await button("Conversation menu", pg).click();
      await menuItem("Branches (2)", pg).click();
      const row = button("Open Branch of Contoso renewal terms", pg);
      await row.waitFor({ state: "visible" });
      await pg.waitForTimeout(500);
      await big(row, "a branch row");
      await shot(pg, `forks-branches-phone-${scheme}.png`);
      await assertNoOverflow(pg, where("branches"));
    } finally {
      await context.close();
    }
  }
});
