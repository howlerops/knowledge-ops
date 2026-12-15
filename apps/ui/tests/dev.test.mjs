// Playwright checks for the dev panel (specs 0220, 0221, 0222 and 0223), against the mock API (mock-dev.mjs). Run with
// `node tests/run.mjs`. Each test gets a fresh browser context and a reset mock. Addresses are @example.com only.
//
// Who: Dan (`dan-token`) is an engineer, Sam (`sam-token`) a shaper, Otto (`otto-token`) an operator without a role.
import test, { before, after, beforeEach, afterEach } from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { startMock } from "./mock-api.mjs";

const require = createRequire(import.meta.url);
const { chromium } = require("playwright");
const here = path.dirname(fileURLToPath(import.meta.url));
const staticDir = process.env.UI_OUT_DIR ?? path.join(here, "..", ".nsh", "out", "KnowledgeOps");
const LONG = 20000;
/** Set to a folder to keep phone pictures of every step of the panel (light and dark). */
const SHOTS = process.env.DEV_SHOTS;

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
  ctx = await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 1 });
  page = await ctx.newPage();
  page.setDefaultTimeout(LONG);
});
afterEach(async () => {
  await ctx.close();
});

const text = (t, pg = page) => pg.getByText(t, { exact: false }).first();
const visible = (t, pg = page) => text(t, pg).waitFor({ state: "visible" });
const field = (label, pg = page) => pg.locator(`input[aria-label="${label}"], textarea[aria-label="${label}"]`);
const button = (name, pg = page) => pg.getByRole("button", { name, exact: true });
const panel = (pg = page) => pg.getByRole("region", { name: "Dev panel" });
const card = (title, pg = page) => pg.getByRole("group", { name: `Request: ${title}`, exact: true });
const devLog = (method, p) => mock.log.filter((r) => r.method === method && (typeof p === "string" ? r.path === p : p.test(r.path)));
const until = async (fn, what, pg = page) => {
  for (let i = 0; i < 200; i++) {
    if (await fn()) return;
    await pg.waitForTimeout(50);
  }
  assert.fail(`timed out waiting for ${what}`);
};
const step = (within, label) => within.locator(`[aria-label="${label}"]`);
const flat = (s) => s.replace(/\s+/g, " ");
/** The top line of a card: its title, its chips and its date (the timeline below always names every step). */
const head = async (c) => flat(await c.innerText()).split(" · ")[0];
const chipSays = async (c, words) => (await head(c)).includes(words);
const panelText = async (pg = page) => (await panel(pg).innerText()).replace(/\s+/g, " ");

async function signIn(token, startPath = "/", pg = page) {
  await pg.goto(mock.url + startPath);
  await field("Dev token", pg).fill(token);
  await pg.getByRole("button", { name: "Sign in" }).click();
  await button("New question", pg).first().waitFor({ state: "visible" }).catch(async () => {
    await button("More", pg).waitFor({ state: "visible" });
  });
}
async function openDev(pg = page) {
  await pg.getByRole("button", { name: /^Dev panel/ }).first().click();
  await panel(pg).waitFor({ state: "visible" });
}
async function closeDev(pg = page) {
  await button("Close dev panel", pg).click();
  await until(async () => (await panel(pg).count()) === 0 || !(await panel(pg).isVisible()), "the panel to close", pg);
}

let seq = 0;
/** A request as the mock keeps it. */
const seed = (over = {}) => {
  seq += 1;
  const r = {
    id: `cr_seed${String(seq).padStart(4, "0")}`, person: "person-sam", status: "opened", title: `Request ${seq}`, description: "Make the sidebar wider.",
    route: "/ask", has_screenshot: false, reason: null, branch: "dev/cr_seed", pull_request_url: "https://github.com/acme/app/pull/12", canary_id: null,
    created_at: "2026-12-04T09:00:00Z", updated_at: "2026-12-04T09:30:00Z", lane: "ui", iteration: 1, ...over,
  };
  mock.state.dev.requests.push(r);
  return r;
};
const plan = (over = {}) => ({
  summary: "Rename the upload button", will_change: ["The button says Add files"], will_not_change: ["What the button does"], screens: ["Vault"],
  outside_ui: false, confidence: "high", confidence_why: "The request names the button.", edited: false, ...over,
});
const planned = (over = {}, planOver = {}) =>
  seed({ status: "planned", pull_request_url: null, branch: null, shape: { state: "plan", questions: [], plan: plan(planOver), rounds: 1, error: null }, ...over });

async function fileOne(templ, t, words, pg = page) {
  await button(templ, pg).click();
  await field("Title", pg).fill(t);
  await field("What should change", pg).fill(words);
  await button("Send request", pg).click();
}

// ---- 0220: plain words, messages, links, budget, lanes ------------------------------------------------------------

test("dev_status_words_are_plain_and_no_branch_is_shown", async () => {
  mock.state.dev.hold = true;
  mock.state.dev.shaping = "on";
  const rows = [
    [{ status: "shaping", shape: { state: "thinking", questions: [], plan: null, rounds: 0, error: null } }, "Checking your request"],
    [{ status: "shaping", shape: { state: "questions", questions: [{ id: "q1", text: "Which page?", answer: null }], plan: null, rounds: 1, error: null } }, "Needs your answer"],
    [{ status: "shaping", shape: { state: "failed", questions: [], plan: null, rounds: 1, error: "The assistant could not be reached. Try again in a moment." } }, "Could not check it"],
    [{ status: "planned", shape: { state: "plan", questions: [], plan: plan(), rounds: 1, error: null } }, "Plan ready for you"],
    [{ status: "queued", waiting: "slot" }, "Waiting its turn"],
    [{ status: "queued", waiting: "not_configured" }, "Saved, not started"],
    [{ status: "queued" }, "Starting soon"],
    [{ status: "dispatched" }, "Building"],
    [{ status: "opened" }, "Ready to try"],
    [{ status: "opened", handoff: "asked" }, "Handing to an engineer"],
    [{ status: "check_failed" }, "Built with problems"],
    [{ status: "refused", reason: "Nothing was changed. The request may need more detail." }, "Not built"],
    [{ status: "failed", reason: "We lost track of this build. Try asking again." }, "Something went wrong"],
    [{ status: "cancelled" }, "Cancelled"],
    [{ status: "in_review" }, "With an engineer"],
    [{ status: "merged" }, "Shipped"],
    [{ status: "closed" }, "Not shipped"],
    [{ status: "paused_by_a_newer_server" }, "Updated"],
  ];
  const made = rows.map(([over, words], i) => [seed({ ...over, title: `Status ${i + 1}`, created_at: `2026-12-0${(i % 9) + 1}T09:00:00Z` }), words]);
  await signIn("sam-token", "/vault");
  await openDev();
  for (const [r, words] of made) {
    const c = card(r.title);
    await c.waitFor({ state: "visible" });
    const t = flat(await c.innerText());
    assert.ok((await head(c)).includes(words), `${r.status}: expected "${words}" in ${JSON.stringify(t)}`);
    assert.ok(!/\b[a-z]+_[a-z_]+\b/.test(t), `${r.status}: a status code is shown in ${t}`);
  }
  const all = await panelText();
  assert.ok(!all.includes("dev/cr_seed"), "a branch name is shown");
  assert.ok(!/\bCI\b/.test(all), "the word CI is shown");
  assert.ok(!/pull request/i.test(all), "a pull request is mentioned");
  // The row shows the date and the page; the server's reasons are shown as they are.
  assert.match(flat(await card("Status 1").innerText()), /Dec 1 · \/ask/);
  await visible("Nothing was changed. The request may need more detail.");
  await visible("We lost track of this build. Try asking again.");
});

test("dev_filed_messages_say_what_happens_next", async () => {
  await signIn("sam-token", "/vault");
  await openDev();
  const cases = [
    ["dispatched", "Your request is being built. It shows here when it is ready to try."],
    ["waiting", "Your request is waiting its turn. It starts when the one before it finishes."],
    ["not_configured", "Your request is saved. Building is not set up on this server yet, so nobody is working on it."],
    ["failed", "Your request is saved, but the build could not be started. The build could not be started. An engineer needs to check the setup."],
  ];
  for (const [i, [mode, words]] of cases.entries()) {
    mock.state.dev.dispatch = mode;
    await fileOne("Change words", `Words ${i}`, "The button says Upload files. It should say Add files.");
    // Filing only saves it: the assistant is off, so the plan is the person's own words and waits for Build it.
    await visible("Your request is saved. Check the plan below, then choose Build it.");
    const c = card(`Words ${i}`);
    await c.waitFor({ state: "visible" });
    await c.getByRole("button", { name: `Build it: Words ${i}` }).click();
    await until(async () => (flat(await c.innerText())).includes(words), `the words for ${mode}`);
  }
  assert.equal(devLog("POST", /\/approve$/).length, 4);
  // The lead's note: a request that waits for setup says nothing is built until the owner finishes it.
  await visible("Nothing is built until the app's owner finishes setting up building.");
});

test("dev_github_links_only_for_an_engineer", async () => {
  seed({ title: "Sam's change", run_url: "https://github.com/acme/app/actions/runs/7" });
  seed({ title: "Dan's change", person: "person-dan" });
  seed({ title: "Dan's build", person: "person-dan", status: "dispatched", pull_request_url: null, run_url: "https://github.com/acme/app/actions/runs/8" });
  await signIn("sam-token");
  await openDev();
  await card("Sam's change").waitFor({ state: "visible" });
  assert.equal(await page.getByRole("button", { name: /GitHub/ }).count(), 0, "a shaper sees a GitHub link");
  assert.ok(!(await panelText()).includes("github.com"));
  await ctx.close();
  ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  page = await ctx.newPage();
  page.setDefaultTimeout(LONG);
  await signIn("dan-token");
  await openDev();
  await card("Dan's change").getByRole("button", { name: "Open Dan's change on GitHub" }).waitFor({ state: "visible" });
  await card("Dan's build").getByRole("button", { name: "See the build of Dan's build on GitHub" }).waitFor({ state: "visible" });
});

test("dev_budget_line_and_reset_date", async () => {
  mock.state.dev.used["person-sam"] = 3;
  await signIn("sam-token");
  await openDev();
  await visible("You have used 3 of your 10 builds this month. They reset on January 1.");
  await closeDev();
  mock.state.dev.limits.runs_limit = 0;
  await openDev();
  await visible("You can describe changes, but builds are turned off for you.");
  // Describing still works.
  await button("New idea").click();
  await field("Title").waitFor({ state: "visible" });
});

test("dev_over_budget_is_said_plainly_and_the_text_is_kept", async () => {
  planned({ title: "Rename" });
  mock.state.dev.used["person-sam"] = 10;
  await signIn("sam-token");
  await openDev();
  const c = card("Rename");
  await c.getByRole("button", { name: "Edit the plan: Rename" }).click();
  await c.locator('textarea[aria-label="What will change (one a line)"]').fill("The button says Add files\nThe tooltip says Add files");
  await c.getByRole("button", { name: "Save and build it" }).click();
  await until(async () => (flat(await c.innerText())).includes("You have used all your builds this month. They reset on January 1."), "the person's cap");
  assert.equal(await c.locator('textarea[aria-label="What will change (one a line)"]').inputValue(), "The button says Add files\nThe tooltip says Add files", "the edited plan was lost");
  // The cap for everyone.
  mock.state.dev.used["person-sam"] = 0;
  mock.state.dev.everyoneUsed = 40;
  await c.getByRole("button", { name: "Save and build it" }).click();
  await until(async () => (flat(await c.innerText())).includes("All builds for this month are used up. They reset on January 1."), "everyone's cap");
  // A server that counts at filing: the form keeps the words.
  mock.state.dev.fileBudgetSpent = "person";
  await fileOne("New idea", "Recent questions", "Show my three latest questions under the box.");
  await visible("You have used all your builds this month.");
  assert.equal(await field("Title").inputValue(), "Recent questions");
  assert.equal(await field("What should change").inputValue(), "Show my three latest questions under the box.");
});

test("dev_waiting_its_turn", async () => {
  mock.state.dev.dispatch = "waiting";
  planned({ title: "Rename" });
  await signIn("sam-token");
  await openDev();
  const c = card("Rename");
  await c.getByRole("button", { name: "Build it: Rename" }).click();
  await until(() => chipSays(c, "Waiting its turn"), "the chip");
  await until(async () => flat(await c.innerText()).includes("Your request is waiting its turn. It starts when the one before it finishes."), "the waiting words");
  // Still waiting, it can be cancelled.
  await c.getByRole("button", { name: "Cancel request: Rename" }).waitFor({ state: "visible" });
});

test("dev_engineer_allows_changes_beyond_the_screens", async () => {
  planned({ title: "New export", person: "person-dan" }, { outside_ui: true });
  await signIn("dan-token");
  await openDev();
  const c = card("New export");
  await c.getByText("This needs changes beyond the app's screens. An engineer has to allow that first.").waitFor({ state: "visible" });
  assert.equal(await c.getByRole("button", { name: "Build it: New export" }).count(), 0);
  await c.getByText("Only the app's screens may change.").waitFor({ state: "visible" });
  await c.getByRole("button", { name: "Allow changes beyond the screens" }).click();
  await until(() => devLog("POST", /\/lane$/).length === 1, "the lane");
  assert.deepEqual(devLog("POST", /\/lane$/)[0].body, { lane: "wide" });
  await c.getByText("Changes beyond the app's screens are allowed.").waitFor({ state: "visible" });
  await c.getByRole("button", { name: "Build it: New export" }).waitFor({ state: "visible" });
  await c.getByRole("button", { name: "Keep to the app's screens" }).click();
  await until(() => devLog("POST", /\/lane$/).length === 2, "the lane back");
  assert.deepEqual(devLog("POST", /\/lane$/)[1].body, { lane: "ui" });
  await c.getByText("Only the app's screens may change.").waitFor({ state: "visible" });
  // A running request has no lane control.
  seed({ title: "Running", person: "person-dan", status: "dispatched" });
  await button("Refresh").click();
  await card("Running").waitFor({ state: "visible" });
  assert.equal(await card("Running").getByRole("button", { name: /screens/ }).count(), 0);
});

test("dev_shaper_sees_no_lane_control", async () => {
  planned({ title: "New export" }, { outside_ui: true });
  planned({ title: "Rename" });
  await signIn("sam-token");
  await openDev();
  await card("New export").waitFor({ state: "visible" });
  assert.equal(await page.getByRole("button", { name: /beyond the screens|Keep to the app's screens/ }).count(), 0);
  assert.ok(!(await panelText()).includes("Only the app's screens may change."));
  assert.equal(await page.getByRole("button", { name: "Everyone's" }).count(), 0, "a shaper sees everyone's");
});

// ---- 0221: templates, pointing, questions and the plan ----------------------------------------------------------

test("dev_templates_show_their_example_and_send_kind", async () => {
  await signIn("sam-token", "/vault");
  await openDev();
  for (const t of ["Change words", "Change how something looks", "Something is broken", "New idea"]) await button(t).waitFor({ state: "visible" });
  assert.equal(await field("Title").count(), 0, "the form shows before a starting point is chosen");
  await button("Change words").click();
  await visible("For example: On the Vault page the button says Upload files. It should say Add files.");
  assert.equal(await field("What should change").getAttribute("placeholder"), "Where is it, what does it say now, and what should it say?");
  await field("Title").fill("Will be dropped");
  await button("Start over").click();
  await button("Something is broken").click();
  await visible("For example: On a phone I open a document and tap Share.");
  assert.equal(await field("What should change").getAttribute("placeholder"), "What did you do, what happened, and what did you expect?");
  assert.equal(await field("Title").inputValue(), "", "Start over kept the title");
  await field("Title").fill("Share does nothing");
  await field("What should change").fill("I tap Share on a phone and nothing opens.");
  await button("Send request").click();
  await until(() => devLog("POST", "/v1/dev/requests").length === 1, "the request");
  assert.deepEqual(devLog("POST", "/v1/dev/requests")[0].body, { title: "Share does nothing", description: "I tap Share on a phone and nothing opens.", route: "/vault", kind: "broken" });
  // Back to the four after sending.
  await button("New idea").waitFor({ state: "visible" });
});

async function pointAtUpload(pg = page) {
  await button("Point at it", pg).click();
  await visible("Tap the part of the app you mean.", pg);
  await until(async () => (await panel(pg).count()) === 0 || !(await panel(pg).isVisible()), "the panel to close", pg);
  const box = await pg.getByRole("button", { name: "Upload files" }).first().boundingBox();
  await pg.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
  await panel(pg).waitFor({ state: "visible" });
}

test("dev_point_at_it_records_the_element_and_can_be_removed", async () => {
  await signIn("sam-token", "/vault");
  await visible("Upload files");
  await openDev();
  await button("Change words").click();
  await visible("Your title, your words and the page address.");
  await pointAtUpload();
  await visible("You pointed at: Upload files on /vault");
  await visible("Your title, your words, the page address, and the part you pointed at: its name, the window size and the theme.");
  // The tap went to the panel, not to the app: no upload was started.
  assert.equal(mock.log.filter((r) => r.method === "POST" && r.path.startsWith("/v1/files")).length, 0);
  await button("Remove the part you pointed at").click();
  assert.equal(await page.getByText("You pointed at:").count(), 0);
  await visible("Your title, your words and the page address.");
  await pointAtUpload();
  await field("Title").fill("Add files");
  await field("What should change").fill("The button should say Add files.");
  await button("Send request").click();
  await until(() => devLog("POST", "/v1/dev/requests").length === 1, "the request");
  const sent = devLog("POST", "/v1/dev/requests")[0].body;
  assert.equal(sent.kind, "words");
  assert.deepEqual(Object.keys(sent.pointed).sort(), ["component", "label", "role", "route", "text", "theme", "viewport"]);
  assert.equal(sent.pointed.label, "Upload files");
  assert.equal(sent.pointed.role, "button");
  assert.equal(sent.pointed.route, "/vault");
  assert.equal(sent.pointed.component, null);
  assert.ok(sent.pointed.text === null || sent.pointed.text.length <= 200);
  assert.deepEqual(sent.pointed.viewport, { width: 1440, height: 900 });
  assert.equal(sent.pointed.theme, "light");
});

test("dev_point_at_it_cancel_records_nothing", async () => {
  await signIn("sam-token", "/vault");
  await openDev();
  await button("Change words").click();
  await field("Title").fill("Kept");
  await button("Point at it").click();
  await visible("Tap the part of the app you mean.");
  await button("Cancel pointing").click();
  await panel().waitFor({ state: "visible" });
  assert.equal(await page.getByText("You pointed at:").count(), 0);
  assert.equal(await field("Title").inputValue(), "Kept", "the title was lost");
  await button("Point at it").click();
  await visible("Tap the part of the app you mean.");
  await page.keyboard.press("Escape");
  await panel().waitFor({ state: "visible" });
  assert.equal(await page.getByText("You pointed at:").count(), 0);
  await field("What should change").fill("Words");
  await button("Send request").click();
  await until(() => devLog("POST", "/v1/dev/requests").length === 1, "the request");
  assert.ok(!("pointed" in devLog("POST", "/v1/dev/requests")[0].body));
});

test("dev_thinking_then_questions_then_plan", async () => {
  Object.assign(mock.state.dev, { shaping: "on", hold: true, script: [{ questions: ["Which button do you mean?", "What should it say?"] }, { plan: { confidence: "high" } }] });
  await signIn("sam-token", "/vault");
  await openDev();
  await fileOne("Change words", "Rename upload", "The upload button should say something else.");
  await visible("Your request is saved. The assistant is reading it now.");
  const c = card("Rename upload");
  await c.getByText("The assistant is reading your request.").waitFor({ state: "visible" });
  assert.match(flat(await c.innerText()), /Checking your request/);
  // It asks again every 2 seconds while open, and stops when the panel closes.
  const gets = () => devLog("GET", /^\/v1\/dev\/requests\/cr_mock\d+$/).length;
  await until(() => gets() >= 1, "a look at the request");
  await closeDev();
  const closedAt = gets();
  await page.waitForTimeout(2600);
  assert.equal(gets(), closedAt, "the panel asked while closed");
  await openDev();
  mock.state.dev.hold = false;
  await until(() => chipSays(c, "Needs your answer"), "the questions");
  await c.locator('textarea[aria-label="Which button do you mean?"]').fill("The one at the top");
  await c.locator('textarea[aria-label="What should it say?"]').fill("Add files");
  await c.getByRole("button", { name: "Send answers: Rename upload" }).click();
  await until(() => devLog("POST", /\/answers$/).length === 1, "the answers");
  assert.deepEqual(devLog("POST", /\/answers$/)[0].body, { answers: [{ id: "q1", answer: "The one at the top" }, { id: "q2", answer: "Add files" }] });
  await until(() => chipSays(c, "Plan ready for you"), "the plan");
  const t = flat(await c.innerText());
  for (const words of ["What will change", "The words on the button", "What will not change", "Where", "How sure: Sure"]) assert.ok(t.includes(words), `missing ${words}`);
});

test("dev_answers_must_all_be_filled", async () => {
  seed({ title: "Two questions", status: "shaping", shape: { state: "questions", questions: [{ id: "q1", text: "Which page?", answer: null }, { id: "q2", text: "What colour?", answer: null }], plan: null, rounds: 1, error: null } });
  await signIn("sam-token");
  await openDev();
  const c = card("Two questions");
  await c.locator('textarea[aria-label="Which page?"]').fill("Vault");
  await c.getByRole("button", { name: "Send answers: Two questions" }).click();
  await c.getByText("Answer question 2 before sending.").waitFor({ state: "visible" });
  assert.equal(devLog("POST", /\/answers$/).length, 0);
});

test("dev_build_it_sends_approve_and_shows_building", async () => {
  mock.state.dev.dispatch = "dispatched";
  await signIn("sam-token", "/vault");
  await openDev();
  await fileOne("Change words", "Add files", "On the Vault page the button says Upload files.\nIt should say Add files.");
  const c = card("Add files");
  await c.waitFor({ state: "visible" });
  // The assistant is off (the lead's default): no questions, no "How sure", and the plan is the person's own words.
  const t = flat(await c.innerText());
  assert.ok(!t.includes("How sure"), "a confidence is shown that nobody checked");
  assert.ok(t.includes("No assistant checked this request."));
  assert.ok(t.includes("On the Vault page the button says Upload files.") && t.includes("It should say Add files."));
  await c.getByRole("button", { name: "Build it: Add files" }).click();
  await until(() => devLog("POST", /\/approve$/).length === 1, "the approval");
  assert.deepEqual(devLog("POST", /\/approve$/)[0].body, {});
  await until(() => chipSays(c, "Building"), "Building");
  assert.equal(await step(c, "Building, current").count(), 1);
});

test("dev_edit_the_plan_sends_the_edited_lines", async () => {
  mock.state.dev.dispatch = "dispatched";
  planned({ title: "Rename" });
  await signIn("sam-token");
  await openDev();
  const c = card("Rename");
  await c.getByRole("button", { name: "Edit the plan: Rename" }).click();
  await c.locator('input[aria-label="In a line"]').fill("Say Add files on the upload button");
  await c.locator('textarea[aria-label="What will change (one a line)"]').fill("The button says Add files\n\nThe tooltip says Add files");
  await c.locator('textarea[aria-label="What will not change (one a line)"]').fill("Where the button sits");
  await c.locator('textarea[aria-label="Where (one screen a line)"]').fill("Vault");
  await c.getByRole("button", { name: "Save and build it" }).click();
  await until(() => devLog("POST", /\/approve$/).length === 1, "the approval");
  assert.deepEqual(devLog("POST", /\/approve$/)[0].body, {
    plan: { summary: "Say Add files on the upload button", will_change: ["The button says Add files", "The tooltip says Add files"], will_not_change: ["Where the button sits"], screens: ["Vault"] },
  });
  await until(() => chipSays(c, "Building"), "Building");
});

test("dev_not_sure_plan_says_so", async () => {
  planned({ title: "Unsure" }, { confidence: "low", confidence_why: "The request does not say which page." });
  planned({ title: "Fairly" }, { confidence: "medium", confidence_why: "Two buttons could be meant." });
  planned({ title: "Sure one" });
  await signIn("sam-token");
  await openDev();
  const low = flat(await card("Unsure").innerText());
  assert.ok(low.includes("How sure: Not sure") && low.includes("The request does not say which page."));
  assert.ok(low.includes("The assistant is not sure. Answering more or adding detail usually helps."));
  assert.ok((flat(await card("Fairly").innerText())).includes("How sure: Fairly sure"));
  assert.ok((flat(await card("Fairly").innerText())).includes("The assistant is not sure."));
  const sure = flat(await card("Sure one").innerText());
  assert.ok(sure.includes("How sure: Sure") && !sure.includes("The assistant is not sure."));
  // Any confidence may be built.
  await card("Unsure").getByRole("button", { name: "Build it: Unsure" }).waitFor({ state: "visible" });
});

test("dev_outside_screens_plan_cannot_be_built_by_a_shaper", async () => {
  planned({ title: "New export" }, { outside_ui: true });
  await signIn("sam-token");
  await openDev();
  const c = card("New export");
  await c.getByText("This needs changes beyond the app's screens. An engineer has to allow that first.").waitFor({ state: "visible" });
  assert.equal(await c.getByRole("button", { name: "Build it: New export" }).count(), 0);
  assert.equal(await c.getByRole("button", { name: "Edit the plan: New export" }).count(), 0);
  // The person can still change the request or cancel it.
  await c.getByRole("button", { name: "Change my request: New export" }).waitFor({ state: "visible" });
  await c.getByRole("button", { name: "Cancel request: New export" }).waitFor({ state: "visible" });
});

test("dev_check_limit_is_said_plainly", async () => {
  mock.state.dev.shapeLimited = true;
  seed({ title: "Failed check", status: "shaping", shape: { state: "failed", questions: [], plan: null, rounds: 1, error: "The assistant could not be reached. Try again in a moment." } });
  seed({ title: "Asked", status: "shaping", shape: { state: "questions", questions: [{ id: "q1", text: "Which page?", answer: null }], plan: null, rounds: 1, error: null } });
  await signIn("sam-token");
  await openDev();
  const f = card("Failed check");
  await f.getByText("The assistant could not be reached. Try again in a moment.").waitFor({ state: "visible" });
  await f.getByRole("button", { name: "Try again: Failed check" }).click();
  await f.getByText("You have checked many requests today. Try again tomorrow.").waitFor({ state: "visible" });
  const a = card("Asked");
  await a.locator('textarea[aria-label="Which page?"]').fill("Vault");
  await a.getByRole("button", { name: "Send answers: Asked" }).click();
  await a.getByText("You have checked many requests today. Try again tomorrow.").waitFor({ state: "visible" });
});

// ---- 0222: steps, history, pictures, a change, looks good, new, everyone's ---------------------------------------

test("dev_timeline_and_history_in_plain_words", async () => {
  seed({
    title: "Blue buttons", iteration: 2, events: [
      { at: "2026-12-04T09:00:00Z", kind: "filed", iteration: 1, text: null },
      { at: "2026-12-04T09:01:00Z", kind: "plan_ready", iteration: 1, text: null },
      { at: "2026-12-04T09:02:00Z", kind: "approved", iteration: 1, text: null },
      { at: "2026-12-04T09:20:00Z", kind: "built", iteration: 1, text: null },
      { at: "2026-12-04T09:30:00Z", kind: "change_asked", iteration: 2, text: "Make it a darker blue" },
      { at: "2026-12-04T09:50:00Z", kind: "built", iteration: 2, text: null },
    ],
  });
  seed({ title: "Problems", status: "check_failed" });
  seed({ title: "Refused", status: "refused" });
  seed({ title: "Gone", status: "cancelled" });
  seed({ title: "Done", status: "merged" });
  await signIn("sam-token");
  await openDev();
  const c = card("Blue buttons");
  await c.waitFor({ state: "visible" });
  assert.match(flat(await c.innerText()), /Try 2/);
  for (const label of ["Planned, done", "Building, done", "Ready to try, current", "With an engineer, not yet", "Shipped, not yet"])
    assert.equal(await step(c, label).count(), 1, `missing step ${label}`);
  assert.equal(await step(card("Problems"), "Ready to try, has a problem").count(), 1);
  assert.equal(await step(card("Refused"), "Building, has a problem").count(), 1);
  assert.equal(await card("Gone").getByRole("list", { name: "Progress" }).count(), 0, "a cancelled request has steps");
  assert.equal(await step(card("Done"), "Shipped, done").count(), 1);
  await c.getByRole("button", { name: "What happened: Blue buttons" }).click();
  const history = c.getByRole("list", { name: "What happened: Blue buttons" });
  await history.getByText('You asked for a change: "Make it a darker blue"').waitFor({ state: "visible" });
  const lines = flat(await history.innerText());
  for (const words of ["You sent the request", "Plan ready", "Approved to build", "Ready to try"]) assert.ok(lines.includes(words), `missing ${words}`);
  assert.ok(lines.indexOf("You sent the request") < lines.indexOf("You asked for a change"), "not oldest first");
});

test("dev_try_it_and_before_after_pictures", async () => {
  const r = seed({ title: "Blue buttons", canary_id: "can-1", screenshots: { iteration: 1, before: true, after: true } });
  mock.state.dev.canaryBundles.push("can-1");
  mock.state.dev.pictures[r.id] = { before: true, after: true };
  await signIn("sam-token");
  await openDev();
  const c = card("Blue buttons");
  for (const label of ["Before the change", "After the change"]) {
    const img = c.getByLabel(label);
    await img.waitFor({ state: "visible" });
  }
  await until(() => devLog("GET", `/v1/dev/requests/${r.id}/screenshots/before`).length === 1 && devLog("GET", `/v1/dev/requests/${r.id}/screenshots/after`).length === 1, "both pictures");
  assert.equal(await c.getByText("This picture is not available.").count(), 0);
  // An older try's pictures are not shown.
  assert.equal(await c.getByRole("button", { name: "Try this build: Blue buttons" }).count(), 0);
  await c.getByRole("button", { name: "Try it: Blue buttons" }).click();
  await until(() => devLog("POST", "/v1/dev/canary").length === 1, "the switch");
  assert.deepEqual(devLog("POST", "/v1/dev/canary")[0].body, { canary_id: "can-1" });
});

test("dev_missing_picture_is_said", async () => {
  const r = seed({ title: "Half", screenshots: { iteration: 2, before: true, after: true }, iteration: 2 });
  mock.state.dev.pictures[r.id] = { before: true };
  seed({ title: "Old pictures", screenshots: { iteration: 1, before: true, after: true }, iteration: 2 });
  await signIn("sam-token");
  await openDev();
  const c = card("Half");
  await c.getByLabel("Before the change").waitFor({ state: "visible" });
  await c.getByText("This picture is not available.").waitFor({ state: "visible" });
  assert.equal(await card("Old pictures").getByRole("group", { name: "Before and after" }).count(), 0, "an older try's pictures are shown");
});

test("dev_ask_for_a_change_sends_the_message_and_shows_building", async () => {
  mock.state.dev.dispatch = "dispatched";
  seed({ title: "Blue buttons", canary_id: "can-1" });
  seed({ title: "Refused", status: "refused", reason: "Nothing was changed. The request may need more detail." });
  await signIn("sam-token");
  await openDev();
  const c = card("Blue buttons");
  await c.getByRole("button", { name: "Ask for a change: Blue buttons" }).click();
  await c.locator('textarea[aria-label="What should be different?"]').fill("Make it a darker blue");
  await c.getByRole("button", { name: "Send the change: Blue buttons" }).click();
  await until(() => devLog("POST", /\/revise$/).length === 1, "the change");
  assert.deepEqual(devLog("POST", /\/revise$/)[0].body, { message: "Make it a darker blue" });
  await until(() => chipSays(c, "Building"), "Building");
  assert.match(flat(await c.innerText()), /Try 2/);
  assert.equal(await c.getByRole("button", { name: "Try it: Blue buttons" }).count(), 0, "the old build is still offered");
  // A request that was not built can be asked again too.
  await card("Refused").getByRole("button", { name: "Ask for a change: Refused" }).waitFor({ state: "visible" });
});

test("dev_looks_good_then_with_an_engineer_then_shipped", async () => {
  const r = seed({ title: "Blue buttons" });
  await signIn("sam-token");
  await openDev();
  const c = card("Blue buttons");
  await c.getByText("An engineer reviews it before it reaches everyone.").waitFor({ state: "visible" });
  // Not set up: said plainly, nothing changes.
  await c.getByRole("button", { name: "Looks good: Blue buttons" }).click();
  await c.getByText("Handing to an engineer is not set up on this server yet.").waitFor({ state: "visible" });
  mock.state.dev.dispatch = "dispatched";
  await c.getByRole("button", { name: "Looks good: Blue buttons" }).click();
  await until(() => chipSays(c, "Handing to an engineer"), "the hand over");
  assert.equal(await c.getByRole("button", { name: "Looks good: Blue buttons" }).count(), 0);
  assert.equal(await c.getByRole("button", { name: "Ask for a change: Blue buttons" }).count(), 0);
  for (const [status, words] of [["in_review", "With an engineer"], ["merged", "Shipped"], ["closed", "Not shipped"]]) {
    Object.assign(r, { status, handoff: null });
    await button("Refresh").click();
    await until(() => chipSays(c, words), words);
  }
});

test("dev_badge_counts_new_and_clears_when_opened", async () => {
  const far = [];
  for (let i = 0; i < 6; i++) far.push(seed({ title: `Older ${i}`, status: "merged", created_at: `2026-12-0${i + 1}T09:00:00Z` }));
  const target = seed({ title: "Blue buttons", created_at: "2026-11-01T09:00:00Z" });
  mock.state.dev.notifications.push(
    { id: "dn_AAAAAAAAAAAAAAAAAAAAA1", person: "person-sam", kind: "ready_to_try", request_id: target.id, title: "Blue buttons", at: "2026-12-14T08:00:00Z", read: false },
    { id: "dn_AAAAAAAAAAAAAAAAAAAAA2", person: "person-sam", kind: "shipped", request_id: far[0].id, title: "Older 0", at: "2026-12-14T07:00:00Z", read: false },
    { id: "dn_AAAAAAAAAAAAAAAAAAAAA3", person: "person-sam", kind: "needs_you", request_id: far[1].id, title: "Older 1", at: "2026-12-13T07:00:00Z", read: true },
  );
  const phone = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 1, isMobile: true, hasTouch: true });
  const pg = await phone.newPage();
  pg.setDefaultTimeout(LONG);
  try {
    await signIn("sam-token", "/ask", pg);
    await button("Dev panel, 2 new", pg).waitFor({ state: "visible" });
    await button("Dev panel, 2 new", pg).click();
    await panel(pg).waitFor({ state: "visible" });
    const news = pg.getByRole("group", { name: "New" });
    await news.getByRole("button", { name: "Ready to try: Blue buttons" }).waitFor({ state: "visible" });
    await news.getByRole("button", { name: "Shipped: Older 0" }).waitFor({ state: "visible" });
    assert.equal(await news.getByRole("button", { name: "Needs you: Older 1" }).count(), 0, "a read one is new");
    await until(() => devLog("POST", "/v1/dev/notifications/read").length === 1, "marking read", pg);
    assert.deepEqual(devLog("POST", "/v1/dev/notifications/read")[0].body, { all: true });
    // A tap scrolls to the request.
    await card("Blue buttons", pg).waitFor({ state: "attached" });
    await news.getByRole("button", { name: "Ready to try: Blue buttons" }).click();
    await until(async () => {
      const b = await card("Blue buttons", pg).boundingBox();
      return b && b.y >= 0 && b.y < 844;
    }, "the card to scroll into view", pg);
    await closeDev(pg);
    await button("Dev panel", pg).waitFor({ state: "visible" });
    assert.ok(devLog("GET", "/v1/dev/notifications").length >= 2, "the count was not read again on closing");
  } finally {
    await phone.close();
  }
});

test("dev_engineer_sees_everyones_requests_read_only", async () => {
  seed({ title: "Sam's build", canary_id: "can-9" });
  planned({ title: "Sam's plan" });
  seed({ title: "Dan's own", person: "person-dan" });
  await signIn("dan-token");
  await openDev();
  await card("Dan's own").waitFor({ state: "visible" });
  assert.equal(await card("Sam's build").count(), 0, "Mine shows others' requests");
  await page.getByRole("tab", { name: "Everyone's" }).click();
  await until(() => devLog("GET", "/v1/dev/requests?scope=all").length >= 1, "everyone's");
  const b = card("Sam's build");
  await b.waitFor({ state: "visible" });
  assert.match(flat(await b.innerText()), /From Sam Ortega \(northwind\)/);
  for (const name of [/^Try it/, /^Looks good/, /^Ask for a change/, /^Cancel request/]) assert.equal(await b.getByRole("button", { name }).count(), 0, `${name} on another's request`);
  const p = card("Sam's plan");
  for (const name of [/^Build it/, /^Edit the plan/, /^Change my request/, /^Cancel request/]) assert.equal(await p.getByRole("button", { name }).count(), 0, `${name} on another's plan`);
  // The lane control stays (0220 rule 13).
  await p.getByRole("button", { name: "Allow changes beyond the screens" }).waitFor({ state: "visible" });
  // And an engineer may open it on GitHub.
  await b.getByRole("button", { name: "Open Sam's build on GitHub" }).waitFor({ state: "visible" });
});

// ---- 0223: people -----------------------------------------------------------------------------------------------

const entry = (over = {}) => {
  const a = { id: `da_${String(mock.state.dev.access.length + 1).padStart(22, "B")}`, tenant_slug: "northwind", email: "sam@example.com", role: "shaper", monthly_runs: null, source: "app", added_at: "2026-12-01T09:00:00Z", updated_at: "2026-12-01T09:00:00Z", ...over };
  mock.state.dev.access.push(a);
  return a;
};
const person = (email, pg = page) => pg.getByRole("group", { name: `Person: ${email}` });

test("dev_people_tab_only_for_an_operator", async () => {
  await signIn("dan-token");
  await openDev();
  await button("Change words").waitFor({ state: "visible" });
  assert.equal(await page.getByRole("tab", { name: "People" }).count(), 0, "an engineer who is not an operator sees People");
  await closeDev();
  // An operator without a role: People only.
  await ctx.close();
  ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  page = await ctx.newPage();
  page.setDefaultTimeout(LONG);
  const asked = devLog("GET", /^\/v1\/dev\/requests/).length;
  await signIn("otto-token");
  await openDev();
  await page.getByRole("group", { name: "People" }).waitFor({ state: "visible" });
  assert.equal(await page.getByRole("tab", { name: "Requests" }).count(), 0);
  assert.equal(await button("Change words").count(), 0, "an operator without a role can file");
  assert.equal(devLog("GET", /^\/v1\/dev\/requests/).length, asked, "an operator without a role asked for requests");
  // An engineer who is also an operator: both.
  mock.state.dev.operators.push("person-dan");
  await ctx.close();
  ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  page = await ctx.newPage();
  page.setDefaultTimeout(LONG);
  await signIn("dan-token");
  await openDev();
  await page.getByRole("tab", { name: "People" }).click();
  await page.getByRole("group", { name: "People" }).waitFor({ state: "visible" });
  await page.getByRole("tab", { name: "Requests" }).click();
  await button("Change words").waitFor({ state: "visible" });
});

test("dev_people_list_shows_roles_budgets_and_server_settings_entries", async () => {
  entry();
  entry({ email: "zero@example.com", monthly_runs: 0 });
  entry({ email: "pat@example.com", role: "engineer", monthly_runs: 20, tenant_slug: "contoso" });
  mock.state.dev.used["person-sam"] = 2;
  await signIn("otto-token");
  await openDev();
  await visible("Everyone has used 3 of 40 builds this month.");
  const dan = person("dan@example.com");
  await dan.getByText("Set in the server settings. Change it there.").waitFor({ state: "visible" });
  assert.match(flat(await dan.innerText()), /Engineer/);
  assert.equal(await dan.getByRole("button").count(), 0, "a server settings entry has controls");
  const sam = person("sam@example.com");
  assert.match(flat(await sam.innerText()), /Shaper/);
  assert.match(flat(await sam.innerText()), /Builds this month: 2 of 10/);
  assert.match(flat(await person("zero@example.com").innerText()), /Builds are off/);
  const pat = flat(await person("pat@example.com").innerText());
  assert.ok(/Engineer/.test(pat) && /Builds this month: 0 of 20/.test(pat) && /contoso/.test(pat));
  // Server settings first.
  const order = await page.getByRole("group", { name: /^Person: / }).evaluateAll((els) => els.map((e) => e.getAttribute("aria-label")));
  assert.equal(order[0], "Person: dan@example.com");
});

test("dev_add_a_shaper_with_a_monthly_budget", async () => {
  await signIn("otto-token");
  await openDev();
  await button("Add a person").click();
  const form = page.getByRole("group", { name: "Add a person" });
  await visible("Shapers describe changes and try them. Only the app's screens can change.");
  await visible("Engineers can also allow bigger changes and review everyone's requests.");
  await form.locator('input[aria-label="Workspace"]').fill("northwind");
  await form.locator('input[aria-label="Email"]').fill("new@example.com");
  await form.getByRole("tab", { name: "Shaper" }).click();
  assert.equal(await form.locator('input[aria-label="Monthly builds"]').getAttribute("placeholder"), "Empty for the default (10)");
  await form.locator('input[aria-label="Monthly builds"]').fill("20");
  await button("Add this person").click();
  await until(() => devLog("POST", "/v1/dev/access").length === 1, "the add");
  assert.deepEqual(devLog("POST", "/v1/dev/access")[0].body, { tenant_slug: "northwind", email: "new@example.com", role: "shaper", monthly_runs: 20 });
  const p = person("new@example.com");
  await p.waitFor({ state: "visible" });
  assert.match(flat(await p.innerText()), /Builds this month: 0 of 20/);
  await page.getByRole("group", { name: "Changes" }).getByText("added new@example.com (northwind) as Shaper").waitFor({ state: "visible" });
  // Empty means the default: the field is left out.
  await button("Add a person").click();
  await page.getByRole("group", { name: "Add a person" }).locator('input[aria-label="Workspace"]').fill("northwind");
  await page.getByRole("group", { name: "Add a person" }).locator('input[aria-label="Email"]').fill("eng@example.com");
  await page.getByRole("group", { name: "Add a person" }).getByRole("tab", { name: "Engineer" }).click();
  await button("Add this person").click();
  await until(() => devLog("POST", "/v1/dev/access").length === 2, "the second add");
  assert.deepEqual(devLog("POST", "/v1/dev/access")[1].body, { tenant_slug: "northwind", email: "eng@example.com", role: "engineer" });
});

test("dev_add_refusals_are_plain", async () => {
  entry();
  await signIn("otto-token");
  await openDev();
  await button("Add a person").click();
  const form = page.getByRole("group", { name: "Add a person" });
  const add = async (slug, email) => {
    await form.locator('input[aria-label="Workspace"]').fill(slug);
    await form.locator('input[aria-label="Email"]').fill(email);
    await button("Add this person").click();
  };
  await add("nowhere", "x@example.com");
  await form.getByText("That workspace does not exist.").waitFor({ state: "visible" });
  await add("northwind", "not an address");
  await form.getByText("That email address does not look right.").waitFor({ state: "visible" });
  await add("northwind", "sam@example.com");
  await form.getByText("This person is already on the list.").waitFor({ state: "visible" });
  await add("northwind", "dan@example.com");
  await form.getByText("This person is already on the list.").waitFor({ state: "visible" });
  await form.locator('input[aria-label="Monthly builds"]').fill("lots");
  await add("northwind", "ok@example.com");
  await form.getByText("Monthly builds must be a whole number from 0 to 1000, or empty for the default.").waitFor({ state: "visible" });
  // The words stay for the next try.
  assert.equal(await form.locator('input[aria-label="Email"]').inputValue(), "ok@example.com");
});

test("dev_change_role_and_remove_with_confirm", async () => {
  const a = entry();
  await signIn("otto-token");
  await openDev();
  const p = person("sam@example.com");
  await p.getByRole("button", { name: "Change sam@example.com" }).click();
  await p.getByRole("tab", { name: "Engineer" }).click();
  await p.locator('input[aria-label="Monthly builds"]').fill("5");
  await p.getByRole("button", { name: "Save sam@example.com" }).click();
  await until(() => devLog("PATCH", `/v1/dev/access/${a.id}`).length === 1, "the change");
  assert.deepEqual(devLog("PATCH", `/v1/dev/access/${a.id}`)[0].body, { role: "engineer", monthly_runs: 5 });
  await until(async () => /Engineer/.test(flat(await p.innerText())) && /of 5/.test(flat(await p.innerText())), "the new role");
  await p.getByRole("button", { name: "Remove sam@example.com" }).click();
  await p.getByText("Remove sam@example.com? They will no longer see the dev panel.").waitFor({ state: "visible" });
  await p.getByRole("button", { name: "Keep sam@example.com" }).click();
  assert.equal(devLog("DELETE", `/v1/dev/access/${a.id}`).length, 0);
  await p.getByRole("button", { name: "Remove sam@example.com" }).click();
  await p.getByRole("button", { name: "Yes, remove sam@example.com" }).click();
  await until(() => devLog("DELETE", `/v1/dev/access/${a.id}`).length === 1, "the removal");
  await until(async () => (await person("sam@example.com").count()) === 0, "the entry to go");
});

test("dev_changes_list_in_plain_words", async () => {
  const c = (id, at, over) => ({ id, at, by: "otto@example.com", tenant_slug: "northwind", email: "sam@example.com", role_before: null, role: null, monthly_runs_before: null, monthly_runs: null, ...over });
  mock.state.dev.audit.push(
    c("dc_4", "2026-12-14T12:00:00Z", { action: "removed", role_before: "engineer" }),
    c("dc_3", "2026-12-14T11:00:00Z", { action: "changed", role_before: "engineer", role: "engineer", monthly_runs_before: null, monthly_runs: 20 }),
    c("dc_2", "2026-12-14T10:00:00Z", { action: "changed", role_before: "shaper", role: "engineer" }),
    c("dc_1", "2026-12-14T09:00:00Z", { action: "added", role: "shaper" }),
  );
  await signIn("otto-token");
  await openDev();
  const list = page.getByRole("group", { name: "Changes" });
  await list.getByText("otto@example.com removed sam@example.com").waitFor({ state: "visible" });
  const t = flat(await list.innerText());
  for (const words of ["otto@example.com added sam@example.com (northwind) as Shaper", "changed sam@example.com from Shaper to Engineer", "changed sam@example.com's monthly builds from default to 20", "removed sam@example.com"])
    assert.ok(t.includes(words), `missing "${words}" in ${t}`);
  assert.ok(t.indexOf("removed") < t.indexOf("added"), "not newest first");
  assert.match(t, /Dec 14/);
});

// ---- Phone: fits, big targets, both themes; pictures of every step ------------------------------------------------

test("dev_panel_fits_a_phone_with_big_targets_in_light_and_dark", async () => {
  const r = seed({ title: "Blue buttons", canary_id: "can-1", screenshots: { iteration: 1, before: true, after: true }, run_url: "https://github.com/acme/app/actions/runs/7" });
  mock.state.dev.pictures[r.id] = { before: true, after: true };
  seed({ title: "Two questions", status: "shaping", shape: { state: "questions", questions: [{ id: "q1", text: "Which page do you mean?", answer: null }, { id: "q2", text: "What should it say?", answer: null }], plan: null, rounds: 1, error: null } });
  planned({ title: "Rename the upload button" });
  mock.state.dev.notifications.push({ id: "dn_AAAAAAAAAAAAAAAAAAAAA1", person: "person-sam", kind: "ready_to_try", request_id: r.id, title: "Blue buttons", at: "2026-12-14T08:00:00Z", read: false });
  entry();
  entry({ email: "zero@example.com", monthly_runs: 0 });
  mock.state.dev.used["person-sam"] = 3;
  if (SHOTS) fs.mkdirSync(SHOTS, { recursive: true });
  for (const scheme of ["light", "dark"]) {
    for (const n of mock.state.dev.notifications) n.read = false;
    const phone = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true, colorScheme: scheme });
    const pg = await phone.newPage();
    pg.setDefaultTimeout(LONG);
    const shot = async (name) => {
      await pg.waitForTimeout(400);
      if (SHOTS) await pg.screenshot({ path: path.join(SHOTS, `${name}-${scheme}.png`) });
    };
    const fits = async (what) => {
      const wide = await pg.evaluate(() => document.documentElement.scrollWidth > window.innerWidth + 1 || document.body.scrollWidth > window.innerWidth + 1);
      assert.equal(wide, false, `${what} scrolls sideways (${scheme})`);
      const reg = await panel(pg).boundingBox();
      if (reg) assert.ok(reg.x >= -1 && reg.x + reg.width <= 391, `${what}: the panel is wider than the screen (${scheme})`);
      // Every button in the panel is at least 44 points tall; every text box has 16 pixel text.
      const small = await panel(pg).evaluate((el) =>
        [...el.querySelectorAll('[role=button],button,[role=tab]')].filter((b) => {
          const r = b.getBoundingClientRect();
          return r.width > 0 && r.height > 0 && r.height < 43.5;
        }).map((b) => `${b.getAttribute("aria-label")} ${Math.round(b.getBoundingClientRect().height)}`),
      );
      assert.deepEqual(small, [], `${what}: small targets (${scheme})`);
      const tiny = await panel(pg).evaluate((el) => [...el.querySelectorAll("input,textarea")].filter((i) => parseFloat(getComputedStyle(i).fontSize) < 16).map((i) => i.getAttribute("aria-label")));
      assert.deepEqual(tiny, [], `${what}: text boxes under 16px (${scheme})`);
    };
    try {
      await signIn("sam-token", "/vault", pg);
      await button("Dev panel, 1 new", pg).waitFor({ state: "visible" });
      await shot("00-badge");
      await openDev(pg);
      await until(async () => (await panel(pg).boundingBox())?.x < 0.5, "the panel to slide in", pg);
      await visible("You have used 3 of your 10 builds this month.", pg);
      await fits("the starting points");
      await shot("01-start");
      await button("Change words", pg).click();
      await field("Title", pg).fill("Add files");
      await field("What should change", pg).fill("The upload button should say Add files.");
      await fits("the form");
      await shot("02-form");
      await button("Point at it", pg).click();
      await visible("Tap the part of the app you mean.", pg);
      await shot("03-pointing");
      const box = await pg.getByRole("button", { name: "Upload files" }).first().boundingBox();
      await pg.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
      await visible("You pointed at:", pg);
      await shot("04-pointed");
      await card("Two questions", pg).scrollIntoViewIfNeeded();
      await fits("the questions");
      await shot("05-questions");
      await card("Rename the upload button", pg).scrollIntoViewIfNeeded();
      await shot("06-plan");
      await card("Rename the upload button", pg).getByRole("button", { name: "Edit the plan: Rename the upload button" }).click();
      await fits("editing the plan");
      await shot("07-edit-plan");
      await card("Blue buttons", pg).scrollIntoViewIfNeeded();
      await card("Blue buttons", pg).getByLabel("After the change").waitFor({ state: "visible" });
      await fits("a build to try");
      await shot("08-try-it");
      await card("Blue buttons", pg).getByRole("button", { name: "Ask for a change: Blue buttons" }).click();
      await card("Blue buttons", pg).getByRole("button", { name: "What happened: Blue buttons" }).click();
      await fits("asking for a change");
      await shot("09-ask-for-a-change");
      await closeDev(pg);
      await pg.close();
      // The operator's People tab.
      const p2 = await phone.newPage();
      p2.setDefaultTimeout(LONG);
      await signIn("otto-token", "/ask", p2);
      await openDev(p2);
      await p2.getByRole("group", { name: "Person: sam@example.com" }).waitFor({ state: "visible" });
      await p2.waitForTimeout(400);
      if (SHOTS) await p2.screenshot({ path: path.join(SHOTS, `10-people-${scheme}.png`) });
      await button("Add a person", p2).click();
      await p2.waitForTimeout(400);
      if (SHOTS) await p2.screenshot({ path: path.join(SHOTS, `11-add-a-person-${scheme}.png`) });
      const small = await panel(p2).evaluate((el) =>
        [...el.querySelectorAll('[role=button],button,[role=tab]')].filter((b) => { const r = b.getBoundingClientRect(); return r.width > 0 && r.height > 0 && r.height < 43.5; }).map((b) => b.getAttribute("aria-label")),
      );
      assert.deepEqual(small, [], `People: small targets (${scheme})`);
    } finally {
      await phone.close();
    }
  }
});
