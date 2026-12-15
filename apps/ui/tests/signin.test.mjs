// Playwright checks for spec 0217: the token box on the sign-in screen only when the server allows it, and a
// person's own tokens for AI tools in Settings (made, shown once, listed, revoked). Run with `node tests/run.mjs`.
// Each test gets a fresh browser context and a reset mock API. No addresses are used.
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
const LONG = 20000;

let mock, browser, ctx, page;
before(async () => { mock = await startMock({ staticDir }); browser = await chromium.launch(); });
after(async () => { await browser?.close(); await mock?.close(); });
beforeEach(async () => {
  mock.reset();
  ctx = await browser.newContext({ viewport: { width: 1100, height: 900 } });
  page = await ctx.newPage();
  page.setDefaultTimeout(LONG);
});
afterEach(async () => { await ctx.close(); });

const text = (t) => page.getByText(t, { exact: false }).first();
const visible = (t) => text(t).waitFor({ state: "visible" });
const field = (label) => page.locator(`input[aria-label="${label}"], textarea[aria-label="${label}"]`);
const button = (name) => page.getByRole("button", { name, exact: true });
const requests = (method, p) => mock.log.filter((r) => r.method === method && r.path === p);
const until = async (fn, what) => {
  for (let i = 0; i < 200; i++) { if (await fn()) return; await page.waitForTimeout(50); }
  assert.fail(`timed out waiting for ${what}`);
};
const inApp = () => button("New question").first().waitFor({ state: "visible" }).catch(() => button("More").waitFor({ state: "visible" }));

async function devSignIn(token, startPath = "/") {
  await page.goto(mock.url + startPath);
  await field("Dev token").waitFor({ state: "visible" });
  await field("Dev token").fill(token);
  await button("Sign in").click();
  await inApp();
}
async function openTokens() {
  await devSignIn("ann-token", "/settings/customise");
  await page.getByRole("tab", { name: "Tokens", exact: true }).click();
  await visible("Tokens for AI tools");
}

test("ui_signin_the_dev_token_box_still_signs_in_against_the_mock", async () => {
  await devSignIn("ann-token");
});

test("ui_signin_no_token_box_when_the_server_does_not_offer_it", async () => {
  Object.assign(mock.state.auth, { devTokens: false, magic: true });
  await page.goto(mock.url + "/");
  await field("Email address").waitFor({ state: "visible" });
  await button("Email me a sign-in link").waitFor({ state: "visible" });
  assert.equal(await field("Dev token").count(), 0, "no token box");
  assert.equal(await page.getByText("Sign in with a token", { exact: false }).count(), 0, "no way to open a token box");
});

test("ui_signin_a_token_for_ai_tools_is_made_shown_once_listed_and_revoked", async () => {
  await openTokens();
  await visible("No tokens yet");
  assert.equal(await button("Make a token").isDisabled(), true, "no name, no token");
  await field("Token name").fill("Work laptop");
  await button("Make a token").click();
  await visible("This is the only time it is shown");
  const shown = await field("New token").inputValue();
  assert.match(shown, /^ko_mcp_/, "the new token is shown");
  assert.equal(requests("POST", "/v1/me/mcp-tokens").length, 1);
  await visible("Your tokens");
  await visible("Work laptop");
  await visible("not used yet");
  // Done hides it; the list never shows the token again.
  await page.getByRole("button", { name: "Done with the new token" }).click();
  await until(async () => (await field("New token").count()) === 0, "the new token to be hidden");
  assert.equal(await page.getByText(shown, { exact: false }).count(), 0, "the token is not shown again");
  // Revoke takes it off the list.
  await page.getByRole("button", { name: "Revoke Work laptop" }).click();
  await visible("No tokens yet");
  assert.equal(mock.log.filter((r) => r.method === "DELETE" && r.path.startsWith("/v1/me/mcp-tokens/")).length, 1);
});

test("ui_signin_an_eleventh_token_is_refused_in_plain_words", async () => {
  await openTokens();
  for (let i = 1; i <= 11; i++) {
    await field("Token name").fill(`Tool ${i}`);
    await until(async () => !(await button("Make a token").isDisabled()), "the button to be ready");
    await button("Make a token").click();
    if (i <= 10) await visible(`Token for Tool ${i}`);
  }
  await visible("You already have ten tokens. Revoke one first.");
  assert.equal(requests("POST", "/v1/me/mcp-tokens").length, 11);
});
