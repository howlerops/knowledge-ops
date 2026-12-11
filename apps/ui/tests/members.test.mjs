// Playwright checks for sign-in by link and the Members screen (spec 0208's UI, spec 0209). Run with `node tests/run.mjs`.
// Each test gets a fresh browser context and a reset mock API. Addresses are @example.com only.
import test, { before, after, beforeEach, afterEach } from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { startMock, } from "./mock-api.mjs";
import { newToken } from "./mock-members.mjs";
import { overflowing } from "./overflow.mjs";
import { forceNarrowMeasure } from "./forced.mjs";

const require = createRequire(import.meta.url);
const { chromium } = require("playwright");
const here = path.dirname(fileURLToPath(import.meta.url));
const staticDir = process.env.UI_OUT_DIR ?? path.join(here, "..", ".nsh", "out", "KnowledgeOps");
const shotDir = path.join(here, "..", "docs");
const LONG = 20000;

let mock, browser, ctx, page, logs;
before(async () => { mock = await startMock({ staticDir }); browser = await chromium.launch(); });
after(async () => { await browser?.close(); await mock?.close(); });
beforeEach(async () => {
  mock.reset();
  mock.state.auth.magic = true;
  ctx = await browser.newContext({ viewport: { width: 1100, height: 900 }, deviceScaleFactor: 2 });
  page = await ctx.newPage();
  page.setDefaultTimeout(LONG);
  logs = [];
  page.on("console", (m) => logs.push(m.text()));
});
afterEach(async () => { await ctx.close(); });

const text = (t, pg = page) => pg.getByText(t, { exact: false }).first();
const visible = (t, pg = page) => text(t, pg).waitFor({ state: "visible" });
const gone = async (t, pg = page) => assert.equal(await pg.getByText(t, { exact: false }).count(), 0, `"${t}" is shown`);
const field = (label, pg = page) => pg.locator(`input[aria-label="${label}"], textarea[aria-label="${label}"]`);
const button = (name, pg = page) => pg.getByRole("button", { name, exact: true });
const requests = (method, p) => mock.log.filter((r) => r.method === method && r.path === p);
const until = async (fn, what) => {
  for (let i = 0; i < 200; i++) { if (await fn()) return; await page.waitForTimeout(50); }
  assert.fail(`timed out waiting for ${what}`);
};
const inApp = (pg = page) => button("New question", pg).first().waitFor({ state: "visible" }).catch(() => button("More", pg).waitFor({ state: "visible" }));

/** A one-time link the server made for a person, as its token. */
function link(person, patch = {}) {
  const t = newToken();
  mock.state.auth.links.set(t, { person, used: false, expired: false, ...patch });
  return t;
}
async function devSignIn(token, startPath = "/settings/members", pg = page) {
  await pg.goto(mock.url + startPath);
  await text("Sign in with a token", pg).click();
  await field("Dev token", pg).fill(token);
  await button("Sign in", pg).click();
  await inApp(pg);
}
const members = async (pg = page) => { await devSignIn("lea-token", "/settings/members", pg); await visible("Ben Okafor", pg); };
const row = (name, pg = page) => button(`Actions for ${name}`, pg);

// ---- sign-in screen -------------------------------------------------------------------------------------------

test("ui_members_signin_offers_the_email_form_when_links_are_on_and_folds_the_token", async () => {
  await page.goto(mock.url + "/");
  await field("Email address").waitFor({ state: "visible" });
  await button("Email me a sign-in link").waitFor({ state: "visible" });
  assert.equal(await field("Dev token").count(), 0, "the token box is folded away");
  await text("Sign in with a token").click();
  await field("Dev token").waitFor({ state: "visible" });
  // With a provider too: the provider button stays.
  Object.assign(mock.state.auth, { oidc: true });
  await page.goto(mock.url + "/");
  await button("Continue with Fake ID").waitFor({ state: "visible" });
  await button("Email me a sign-in link").waitFor({ state: "visible" });
  // The key absent (links off): the page is what it was, with the token box open and no email form.
  Object.assign(mock.state.auth, { oidc: false, magic: false });
  await page.goto(mock.url + "/");
  await field("Dev token").waitFor({ state: "visible" });
  assert.equal(await field("Email address").count(), 0);
  const cfg = await (await fetch(mock.url + "/auth/config")).json();
  assert.ok(!("magic_link" in cfg));
});

test("ui_members_check_your_email_is_the_same_for_any_address_and_send_again_waits_30_seconds", async () => {
  await page.clock.install();
  await page.goto(mock.url + "/");
  const ask = async (addr) => {
    await field("Email address").fill(addr);
    await button("Email me a sign-in link").click();
    await visible("Check your email");
    return page.evaluate(() => document.body.innerText);
  };
  const known = await ask("ann@example.com");
  assert.match(known, /15\s+minutes/);
  assert.match(known, /spam/i);
  assert.equal((await requests("POST", "/auth/magic/start")[0].body.email), "ann@example.com");
  assert.equal(requests("POST", "/auth/magic/start")[0].header, "ko");
  assert.equal(await button("Send again").isDisabled(), true);
  await visible("You can ask for another in");
  await page.clock.fastForward(31000);
  await until(async () => !(await button("Send again").isDisabled()), "Send again to be enabled");
  await button("Send again").click();
  await until(() => requests("POST", "/auth/magic/start").length === 2, "the second request");
  // A different address: back to the box with what was typed, and the same words for an unknown one.
  await button("Use a different address").click();
  assert.equal(await field("Email address").inputValue(), "ann@example.com");
  const unknown = await ask("nobody-at-all@example.com");
  const norm = (t) => t.replace(/\s+/g, " ").replace(/\d+ seconds/, "N seconds");
  assert.equal(norm(unknown), norm(known));
});

test("ui_members_start_says_a_bad_address_and_when_to_try_again", async () => {
  await page.goto(mock.url + "/");
  await field("Email address").fill("nope");
  await button("Email me a sign-in link").click();
  await visible("That does not look like an email address");
  await field("Email address").fill("");
  await button("Email me a sign-in link").click();
  await visible("That does not look like an email address");
  mock.state.auth.startLimit = 42;
  await field("Email address").fill("ann@example.com");
  await button("Email me a sign-in link").click();
  await visible("Try again in 42 seconds");
  mock.state.auth.startLimit = 300;
  await button("Email me a sign-in link").click();
  await visible("Try again in 5 minutes");
  assert.equal(await page.getByText("Check your email").count(), 0);
});

// ---- the link landing -----------------------------------------------------------------------------------------

test("ui_members_a_link_asks_first_then_signs_in_by_cookie_and_cleans_the_address", async () => {
  const token = link("person-ann");
  await page.goto(`${mock.url}/?magic=${token}`);
  await visible("Sign in to Knowledge Ops");
  await button("Sign in").waitFor({ state: "visible" });
  await page.waitForTimeout(800);
  assert.equal(mock.state.auth.finishes, 0, "signed in without the button");
  assert.equal(await field("Dev token").count(), 0);
  await button("Sign in").click();
  await visible("What would you like to know, Ann?");
  const fin = requests("POST", "/auth/magic/finish");
  assert.equal(fin.length, 1);
  assert.equal(fin[0].header, "ko");
  assert.equal(fin[0].auth, "");
  assert.equal(new URL(page.url()).search, "", "the token is still in the address bar");
  assert.ok(!page.url().includes(token));
  const stored = await page.evaluate(() => JSON.stringify([{ ...localStorage }, { ...sessionStorage }, document.cookie]));
  assert.ok(!stored.includes(token), "the token is in web storage");
  assert.ok(!logs.join("\n").includes(token), "the token was logged");
  // The cookie restores the session on a reload, and the call carries no bearer token.
  await page.reload();
  await visible("What would you like to know, Ann?");
  const me = requests("GET", "/v1/me").at(-1);
  assert.equal(me.auth, "");
  assert.equal(me.cookie, true);
});

test("ui_members_a_used_or_expired_link_says_so_and_offers_a_new_one", async () => {
  const token = link("person-ann");
  await page.goto(`${mock.url}/?magic=${token}`);
  await button("Sign in").click();
  await visible("What would you like to know, Ann?");
  // The same link in another browser: used.
  const other = await browser.newContext({ viewport: { width: 1100, height: 900 } });
  const op = await other.newPage();
  op.setDefaultTimeout(LONG);
  await op.goto(`${mock.url}/?magic=${token}`);
  await button("Sign in", op).click();
  await visible("This link has been used or has expired", op);
  await field("Email address", op).waitFor({ state: "visible" });
  assert.equal(new URL(op.url()).search, "", "the refused token stays in the address");
  // A reload starts clean.
  await op.reload();
  await gone("This link has been used or has expired", op);
  // The server's own redirect for a bad link.
  await op.goto(`${mock.url}/?signin_error=link_invalid`);
  await visible("This link has been used or has expired", op);
  await field("Email address", op).waitFor({ state: "visible" });
  assert.equal(new URL(op.url()).search, "");
  // A malformed one is the same words and spends nothing.
  const before = mock.state.auth.finishes;
  await op.goto(`${mock.url}/?magic=abc`);
  await visible("This link has been used or has expired", op);
  assert.equal(mock.state.auth.finishes, before);
  await other.close();
});

test("ui_members_expired_link_without_mail_says_to_ask_an_administrator", async () => {
  mock.state.auth.magic = false;
  await page.goto(`${mock.url}/?signin_error=link_invalid`);
  await visible("This link has been used or has expired");
  await visible("Ask your administrator for a new one");
  assert.equal(await field("Email address").count(), 0);
});

test("ui_members_a_deactivated_or_erased_person_is_told_why", async () => {
  const t1 = link("person-mara");
  await page.goto(`${mock.url}/?magic=${t1}`);
  await button("Sign in").click();
  await visible("Your account in this workspace has been deactivated");
  assert.equal(new URL(page.url()).search, "");
  const t2 = link("person-ann", { erased: true });
  await page.goto(`${mock.url}/?magic=${t2}`);
  await button("Sign in").click();
  await visible("This account was erased");
  assert.equal(new URL(page.url()).search, "");
});

test("ui_members_too_many_tries_keeps_the_link_and_says_when", async () => {
  const token = link("person-ann");
  mock.state.auth.finishLimit = 30;
  await page.goto(`${mock.url}/?magic=${token}`);
  await button("Sign in").click();
  await visible("Try again in 30 seconds");
  mock.state.auth.finishLimit = null;
  await button("Sign in").click();
  await visible("What would you like to know, Ann?");
});

test("ui_members_sign_out_ends_a_link_session", async () => {
  const token = link("person-ann");
  await page.goto(`${mock.url}/?magic=${token}`);
  await button("Sign in").click();
  await visible("What would you like to know, Ann?");
  await page.getByRole("button", { name: /^Account menu for/ }).click();
  await page.getByRole("menuitem", { name: "Sign out" }).click();
  await button("Email me a sign-in link").waitFor({ state: "visible" });
  await until(() => requests("POST", "/auth/logout").length === 1, "the logout call");
  assert.equal(mock.state.auth.session, false);
  await page.reload();
  await button("Email me a sign-in link").waitFor({ state: "visible" });
  assert.equal(await page.getByText("What would you like to know").count(), 0);
});

// ---- members --------------------------------------------------------------------------------------------------

test("ui_members_lists_people_with_their_state_and_searches", async () => {
  await members();
  await visible("People who can sign in to this workspace");
  const all = await page.evaluate(() => document.body.innerText);
  for (const w of ["Lea Hartmann", "Sam Ortega", "Ann Beaumont", "Ben Okafor", "Mara Lindqvist", "lea@example.com", "Admin", "Pending", "Deactivated", "Never signed in", "3 h ago", "2 d ago"]) {
    assert.ok(all.includes(w), `missing ${w}`);
  }
  await field("Search members").fill("okafor");
  await visible("Ben Okafor");
  await gone("Ann Beaumont");
  await field("Search members").fill("sam@");
  await visible("Sam Ortega");
  await gone("Ben Okafor");
  await field("Search members").fill("zzz");
  await visible("No one matches");
});

test("ui_members_a_member_does_not_see_the_tab_and_is_told_the_page_is_not_theirs", async () => {
  await page.goto(mock.url + "/settings/members");
  await text("Sign in with a token").click();
  await field("Dev token").fill("ann-token");
  await button("Sign in").click();
  await visible("This page isn't available");
  assert.equal(await page.getByRole("tab", { name: "Members" }).count(), 0);
  assert.equal(requests("GET", "/v1/members").length, 0, "a member asked for the list");
});

test("ui_members_a_403_from_the_list_is_handled", async () => {
  // An admin whose right was taken away while the page was open: the routes answer 403.
  await devSignIn("lea-token", "/");
  mock.state.members.forbid = true;
  await page.evaluate(() => { history.pushState({}, "", "/settings/members"); window.dispatchEvent(new PopStateEvent("popstate")); });
  await visible("This page isn't available");
  await visible("Only workspace admins can see or change members");
});

test("ui_members_make_and_remove_admin_deactivate_and_reactivate_rename", async () => {
  await members();
  await button("Make admin for Ben Okafor").click();
  await visible("Ben Okafor is now an admin");
  assert.deepEqual(mock.state.members.bodies.at(-1).body, { admin: true });
  await button("Remove admin for Ben Okafor").click();
  await visible("Ben Okafor is no longer an admin");
  await button("Deactivate for Ben Okafor").click();
  await visible("Ben Okafor was deactivated");
  assert.deepEqual(mock.state.members.bodies.at(-1).body, { active: false });
  await button("Reactivate for Ben Okafor").click();
  await visible("Ben Okafor can sign in again");
  await button("Rename for Ben Okafor").click();
  await field("New name for Ben Okafor").fill("Benedict Okafor");
  await button("Save name").click();
  await visible("Renamed to Benedict Okafor");
  assert.deepEqual(mock.state.members.bodies.at(-1).body, { name: "Benedict Okafor" });
  await visible("Benedict Okafor");
  // The deactivated person's link action is off, with the reason.
  assert.equal(await button("Copy a sign-in link for Mara Lindqvist-Featherstonehaugh").isDisabled(), true);
});

test("ui_members_copy_a_sign_in_link_shows_it_once_with_its_expiry_and_it_signs_in", async () => {
  await ctx.grantPermissions(["clipboard-read", "clipboard-write"]);
  await members();
  await button("Copy a sign-in link for Ben Okafor").click();
  await visible("It works once");
  await visible("30 minutes");
  await visible("UTC");
  const url = await field("Sign-in link").inputValue();
  assert.match(url, /^http:\/\/127\.0\.0\.1:\d+\/auth\/magic\/verify\?token=[A-Za-z0-9_-]{43}$/);
  await button("Copy link").click();
  await until(async () => (await page.evaluate(() => navigator.clipboard.readText())) === url, "the clipboard to hold the link");
  // It opens the landing page in another browser, which signs in as Ben.
  const other = await browser.newContext({ viewport: { width: 1100, height: 900 } });
  const op = await other.newPage();
  op.setDefaultTimeout(LONG);
  await op.goto(url);
  await visible("Sign in to Knowledge Ops", op);
  await button("Sign in", op).click();
  await inApp(op);
  await other.close();
  // Shown once: Done hides it, and a second press makes a new one.
  await button("Done with the link").click();
  assert.equal(await field("Sign-in link").count(), 0);
});

test("ui_members_a_link_without_a_public_address_is_made_whole", async () => {
  await members();
  await button("Copy a sign-in link for Ben Okafor").click();
  await visible("It works once");
  // The mock's path-only form: the page adds its own origin.
  assert.ok((await field("Sign-in link").inputValue()).startsWith(mock.url));
});

test("ui_members_add_a_member_with_and_without_the_link_switch", async () => {
  await members();
  await button("Add member").click();
  await field("Email address").fill("nia@example.com");
  await field("Name").fill("Nia Newcomer");
  assert.ok(await page.getByRole("switch", { name: "Email them a sign-in link" }).count() > 0, "the switch is missing with links on");
  await page.getByRole("switch", { name: "Admin" }).click();
  await button("Add this member").click();
  await visible("Nia Newcomer was added");
  assert.deepEqual(mock.state.members.bodies.at(-1).body, { email: "nia@example.com", name: "Nia Newcomer", admin: true, send_link: true });
  await visible("Nia Newcomer");
});

test("ui_members_add_without_mail_has_no_link_switch", async () => {
  mock.state.auth.magic = false;
  await page.goto(mock.url + "/settings/members");
  await field("Dev token").fill("lea-token");
  await button("Sign in").click();
  await visible("Ben Okafor");
  await button("Add member").click();
  await field("Email address").fill("quiet@example.com");
  assert.equal(await page.getByRole("switch", { name: "Email them a sign-in link" }).count(), 0);
  await button("Add this member").click();
  await visible("quiet was added");
  assert.equal(mock.state.members.bodies.at(-1).body.send_link, false);
});

test("ui_members_every_refusal_is_in_words", async () => {
  await members();
  // Adding.
  await button("Add member").click();
  await field("Email address").fill("not an address");
  await button("Add this member").click();
  await visible("That does not look like an email address");
  await field("Email address").fill("ann@example.com");
  await button("Add this member").click();
  await visible("This person is already a member");
  await field("Email address").fill("x@elsewhere.example");
  await button("Add this member").click();
  await visible("That address belongs to another workspace");
  await button("Cancel adding a member").click();
  // too_many_links
  mock.state.members.liveLinks["person-ben"] = 5;
  await button("Copy a sign-in link for Ben Okafor").click();
  await visible("five unused sign-in links");
  // member_inactive: deactivated on the server after the list was loaded.
  mock.state.members.list.find((m) => m.id === "person-ann").active = false;
  await button("Copy a sign-in link for Ann Beaumont").click();
  await visible("This person is deactivated. Reactivate them first.");
  // break_glass_identity
  mock.state.members.breakGlass.add("person-sam");
  await button("Remove admin for Sam Ortega").click();
  await visible("signs in with the operator's token");
  // last_admin from the server when the list was stale: Sam stops being an admin elsewhere.
  mock.state.members.list.find((m) => m.id === "person-sam").admin = false;
  await button("Remove admin for Lea Hartmann").click();
  await button("Yes, change it").click();
  await visible("There must be at least one admin");
});

test("ui_members_the_last_admin_cannot_be_removed_and_says_why_before_asking", async () => {
  mock.state.members.list.find((m) => m.id === "person-sam").admin = false;
  await members();
  assert.equal(await button("Remove admin for Lea Hartmann").isDisabled(), true);
  assert.equal(await button("Deactivate for Lea Hartmann").isDisabled(), true);
  await visible("There must be at least one admin");
});

test("ui_members_changing_your_own_row_asks_first", async () => {
  await members();
  await button("Remove admin for Lea Hartmann").click();
  await visible("This is you. Remove your own admin role?");
  const patches = () => mock.state.members.bodies.filter((b) => b.method === "PATCH").length;
  assert.equal(patches(), 0);
  await button("Cancel the change").click();
  assert.equal(patches(), 0);
  await button("Remove admin for Lea Hartmann").click();
  await button("Yes, change it").click();
  await visible("Lea Hartmann is no longer an admin");
  assert.equal(patches(), 1);
  // Someone else's row asks nothing.
  await button("Make admin for Ben Okafor").click();
  await visible("Ben Okafor is now an admin");
});

test("ui_members_scim_disables_what_the_provider_owns", async () => {
  mock.state.members.scim = true;
  await members();
  await visible("Your identity provider adds, renames and deactivates people");
  assert.equal(await button("Add member").isDisabled(), true);
  for (const a of ["Deactivate for Ben Okafor", "Rename for Ben Okafor"]) assert.equal(await button(a).isDisabled(), true, a);
  assert.equal(await button("Make admin for Ben Okafor").isDisabled(), false);
  // Removing an admin role a group granted: the server's refusal in words.
  mock.state.members.list.find((m) => m.id === "person-sam").scimAdmin = true;
  await button("Remove admin for Sam Ortega").click();
  await visible("Your identity provider manages this");
});

// ---- phone and widths -----------------------------------------------------------------------------------------

test("ui_members_on_a_phone_the_actions_are_a_menu", async () => {
  const c = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true });
  const pg = await c.newPage();
  pg.setDefaultTimeout(LONG);
  await members(pg);
  assert.equal(await button("Make admin for Ben Okafor", pg).count(), 0, "inline buttons on a phone");
  await row("Ben Okafor", pg).click();
  await pg.getByRole("menuitem", { name: "Make admin for Ben Okafor" }).click();
  await visible("Ben Okafor is now an admin", pg);
  await c.close();
});

const WIDTHS = [320, 375, 393, 430];
test("ui_members_no_text_leaves_its_box_on_the_new_screens_at_any_phone_width", async () => {
  const bad = [];
  for (const width of WIDTHS) {
    mock.reset();
    mock.state.auth.magic = true;
    const c = await browser.newContext({ viewport: { width, height: 852 }, deviceScaleFactor: 3, isMobile: true, hasTouch: true });
    await forceNarrowMeasure(c);
    const pg = await c.newPage();
    pg.setDefaultTimeout(LONG);
    const check = async (name) => {
      await pg.waitForTimeout(500);
      for (const f of await overflowing(pg)) bad.push(`${width} wide, ${name}: "${f.text}" passes ${f.passes}`);
    };
    await pg.goto(mock.url + "/");
    await button("Email me a sign-in link", pg).waitFor({ state: "visible" });
    await check("sign-in, links on");
    await field("Email address", pg).fill("a.very.long.address.indeed@subdomain.example.com");
    await button("Email me a sign-in link", pg).click();
    await visible("Check your email", pg);
    await check("check your email");
    mock.state.auth.startLimit = 300;
    await button("Use a different address", pg).click();
    await button("Email me a sign-in link", pg).click();
    await visible("Try again in 5 minutes", pg);
    await check("rate limited");
    await pg.goto(`${mock.url}/?signin_error=link_invalid`);
    await visible("This link has been used or has expired", pg);
    await check("expired link");
    await pg.goto(`${mock.url}/?magic=${link("person-ann")}`);
    await button("Sign in", pg).waitFor({ state: "visible" });
    await check("link landing");
    mock.state.auth.finishLimit = 30;
    await button("Sign in", pg).click();
    await visible("Try again in 30 seconds", pg);
    await check("landing, rate limited");
    await members(pg);
    await check("members");
    await row("Mara Lindqvist-Featherstonehaugh", pg).click();
    await check("members, menu");
    await pg.keyboard.press("Escape");
    await row("Lea Hartmann", pg).click();
    await pg.getByRole("menuitem", { name: "Remove admin for Lea Hartmann" }).click();
    await check("members, confirm");
    await button("Cancel the change", pg).click();
    await row("Ben Okafor", pg).click();
    await pg.getByRole("menuitem", { name: "Copy a sign-in link for Ben Okafor" }).click();
    await visible("It works once", pg);
    await check("members, link");
    await button("Done with the link", pg).click();
    await row("Ben Okafor", pg).click();
    await pg.getByRole("menuitem", { name: "Rename for Ben Okafor" }).click();
    await check("members, rename");
    await button("Cancel renaming", pg).click();
    await button("Add member", pg).click();
    await button("Add this member", pg).click();
    await visible("That does not look like an email address", pg);
    await check("members, add form");
    mock.state.members.list.find((m) => m.id === "person-sam").admin = false;
    await members(pg);
    await check("members, last admin");
    await c.close();
  }
  assert.deepEqual(bad, [], `text leaves its box:\n${bad.slice(0, 40).join("\n")}`);
});

// ---- screenshots ----------------------------------------------------------------------------------------------

test("ui_members_screenshots", async () => {
  const sizes = [["desktop", { width: 1280, height: 800 }, false], ["phone", { width: 390, height: 844 }, true]];
  for (const [device, viewport, mobile] of sizes) {
    mock.reset();
    mock.state.auth.magic = true;
    const c = await browser.newContext({ viewport, deviceScaleFactor: 2, isMobile: mobile, hasTouch: mobile });
    const pg = await c.newPage();
    pg.setDefaultTimeout(LONG);
    const shot = async (name) => { await pg.waitForTimeout(700); await pg.screenshot({ path: path.join(shotDir, `members-${name}-${device}.png`) }); };
    await pg.goto(mock.url + "/");
    await button("Email me a sign-in link", pg).waitFor({ state: "visible" });
    await shot("signin");
    await field("Email address", pg).fill("ann@example.com");
    await button("Email me a sign-in link", pg).click();
    await visible("Check your email", pg);
    await shot("check-email");
    await pg.goto(`${mock.url}/?magic=${link("person-ann")}`);
    await button("Sign in", pg).waitFor({ state: "visible" });
    await shot("landing");
    await pg.goto(`${mock.url}/?signin_error=link_invalid`);
    await visible("This link has been used or has expired", pg);
    await shot("expired");
    await members(pg);
    await shot("list");
    if (mobile) {
      await row("Ben Okafor", pg).click();
      await shot("menu");
      await pg.keyboard.press("Escape");
      await row("Ben Okafor", pg).click();
      await pg.getByRole("menuitem", { name: "Copy a sign-in link for Ben Okafor" }).click();
    } else {
      await button("Copy a sign-in link for Ben Okafor", pg).click();
    }
    await visible("It works once", pg);
    await shot("link");
    await button("Done with the link", pg).click();
    await button("Add member", pg).click();
    await shot("add");
    await c.close();
  }
});
