// Spec 0079: sign-in through the real UI, in a real browser, against a REAL identity provider
// (Dex), not the mock issuer of the other suites. `scripts/real/oidc.sh` starts Dex and
// ko-server and sets OIDC_ORIGIN (the server) and DEX_ORIGIN; run it, not this file alone.
// Screenshots go to OIDC_SHOTS (default: the OS temp dir), never into apps/ui/docs.
import test, { before, after } from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import os from "node:os";
import path from "node:path";

const require = createRequire(import.meta.url);
const { chromium } = require("playwright");

const origin = process.env.OIDC_ORIGIN;
const dex = process.env.DEX_ORIGIN;
const shots = process.env.OIDC_SHOTS ?? os.tmpdir();
assert.ok(origin && dex, "OIDC_ORIGIN and DEX_ORIGIN are required: run scripts/real/oidc.sh");
const LONG = 20000;
const PASSWORD = "password"; // the Dex test fixture in deploy/dex/config.test.yaml

let browser, ctx, page;
const problems = [];
const button = (name, pg = page) => pg.getByRole("button", { name, exact: true });
const providerButton = (pg = page) => button("Continue with Dex", pg);
const inApp = (pg = page) => button("Open menu", pg).or(button("New question", pg).first()).first().waitFor({ state: "visible" });
const cookies = async () => (await ctx.cookies(origin)).filter((c) => c.name === "ko_session");
const shot = (pg, name) => pg.screenshot({ path: path.join(shots, `oidc-real-${name}.png`) });

async function newContext() {
  ctx = await browser.newContext({ viewport: { width: 1280, height: 800 } });
  page = await ctx.newPage();
  page.setDefaultTimeout(LONG);
  page.on("console", (m) => { if (/content security policy/i.test(m.text())) problems.push(m.text()); });
  page.on("pageerror", (e) => problems.push(String(e)));
}
/** Presses the button; the app opens Dex in a new tab, which is returned. */
async function startSignIn() {
  await page.goto(origin + "/");
  await providerButton().waitFor({ state: "visible" });
  const popup = ctx.waitForEvent("page");
  await providerButton().click();
  const tab = await popup;
  tab.setDefaultTimeout(LONG);
  await tab.waitForURL((u) => u.origin === dex, { timeout: LONG });
  return tab;
}
async function dexLogin(tab, email, password) {
  await tab.locator('input[name="login"]').fill(email);
  await tab.locator('input[name="password"]').fill(password);
  await tab.locator('button[type="submit"], input[type="submit"]').first().click();
}

before(async () => {
  browser = await chromium.launch({ args: (process.env.OIDC_CHROMIUM_ARGS ?? "").split(" ").filter(Boolean) });
  await newContext();
}, { timeout: 60000 });
after(async () => { await browser?.close(); });

test("the sign-in page offers the provider and no dev token", async () => {
  await page.goto(origin + "/");
  await providerButton().waitFor({ state: "visible" });
  assert.equal(await page.locator('input[aria-label="Dev token"]').count(), 0, "a dev token field is offered");
  const cfg = await (await fetch(origin + "/auth/config")).json();
  assert.deepEqual(cfg, { oidc: true, provider_name: "Dex", dev_tokens: false });
  // No dev token exists: a bearer token is refused whatever it says.
  assert.equal((await fetch(origin + "/v1/me", { headers: { authorization: "Bearer dev-token" } })).status, 401);
  await shot(page, "1-signin-card");
});

test("a wrong password stays at Dex and signs nobody in", async () => {
  const tab = await startSignIn();
  // The tab is Dex's own login page: it is another origin, with its own form.
  assert.match(tab.url(), /\/dex\/auth\/local\/login/);
  await dexLogin(tab, "test@example.com", "not-the-password");
  await tab.getByText("Invalid Email Address and password.").waitFor({ state: "visible" });
  assert.equal(new URL(tab.url()).origin, dex, "left Dex after a wrong password");
  await shot(tab, "2-wrong-password");
  assert.equal((await cookies()).length, 0);
  assert.equal(await page.getByText("What would you like to know").count(), 0);
  await tab.close();
  await page.getByText("Finish signing in in the window that opened.").waitFor({ state: "visible" });
  await button("Cancel").click();
  await providerButton().waitFor({ state: "visible" });
});

test("the static user signs in, calls the API, survives a reload, signs out and is refused", async () => {
  const tab = await startSignIn();
  await dexLogin(tab, "test@example.com", PASSWORD);
  await tab.waitForURL((u) => u.origin === origin, { timeout: LONG });
  assert.equal(new URL(tab.url()).pathname, "/");
  assert.ok(!tab.url().includes("signin_error"), `the callback refused: ${tab.url()}`);
  await inApp(tab);
  await inApp(page); // the waiting tab noticed the session
  await page.getByText("What would you like to know, Test?").first().waitFor({ state: "visible" });
  await shot(page, "3-signed-in");

  const [c] = await cookies();
  assert.ok(c, "no session cookie");
  assert.equal(c.httpOnly, true);
  assert.equal(c.sameSite, "Lax");
  assert.equal(await page.evaluate(() => document.cookie), "");

  // An authenticated route, called by the page itself with the cookie (no bearer token).
  const me = await page.evaluate(async () => {
    const r = await fetch("/v1/me", { headers: { "x-requested-with": "ko" } });
    return { status: r.status, body: await r.json() };
  });
  assert.equal(me.status, 200);
  assert.equal(me.body.display_name, "Test");
  assert.ok(me.body.roles.includes("admin"), JSON.stringify(me.body.roles));
  assert.equal(me.body.tenant.slug, "dev");
  assert.equal((await fetch(origin + "/v1/me")).status, 401, "a request without the cookie was accepted");

  await page.reload();
  await inApp();
  await page.getByRole("button", { name: /^Account menu for/ }).waitFor({ state: "visible" });
  assert.equal((await cookies()).length, 1);

  await page.getByRole("button", { name: /^Account menu for/ }).click();
  await page.getByRole("menuitem", { name: "Sign out" }).click();
  await providerButton().waitFor({ state: "visible" });
  const gone = async () => (await cookies()).length === 0;
  for (let i = 0; i < 100 && !(await gone()); i++) await page.waitForTimeout(50);
  assert.ok(await gone(), "the session cookie was not cleared");
  const dead = await fetch(origin + "/v1/me", { headers: { cookie: `ko_session=${c.value}` } });
  assert.equal(dead.status, 401, "the old session still works after sign-out");
  await shot(page, "4-signed-out");
  await tab.close();
});

test("a user outside KO_OIDC_ALLOWED_DOMAINS is refused with a readable message", async () => {
  await ctx.close();
  await newContext();
  const tab = await startSignIn();
  await dexLogin(tab, "outsider@other.example", PASSWORD);
  await tab.waitForURL((u) => u.origin === origin, { timeout: LONG });
  assert.match(tab.url(), /signin_error=domain_not_allowed/);
  await tab.getByText("Your email domain is not allowed to sign in with this provider.").first().waitFor({ state: "visible" });
  assert.equal(await tab.getByText("What would you like to know").count(), 0);
  await shot(tab, "5-domain-refused");
  assert.equal((await cookies()).length, 0, "a session was opened for a refused user");
  await tab.close();
  await button("Cancel").click();
});

test("the page never tripped the content-security policy or threw", () => {
  assert.deepEqual(problems, []);
});
