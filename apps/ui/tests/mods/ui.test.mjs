// Spec 0120 in the built app (Playwright). NEEDS the built app: `nsh package App.tsx --target web` in apps/ui, then
// `node apps/ui/tests/mods/run.mjs --ui`. Written together with the feature in a place where nsh could not be
// run, so these checks have not been executed yet: run them before relying on them.
import test, { before, after, beforeEach, afterEach } from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { startMock } from "../mock-api.mjs";

const require = createRequire(import.meta.url);
const { chromium } = require("playwright");
const here = path.dirname(fileURLToPath(import.meta.url));
const staticDir = process.env.UI_OUT_DIR ?? path.join(here, "..", "..", ".nsh", "out", "KnowledgeOps");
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
  ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  page = await ctx.newPage();
  page.setDefaultTimeout(LONG);
});
afterEach(async () => {
  await ctx.close();
});

const field = (label) => page.locator(`input[aria-label="${label}"], textarea[aria-label="${label}"]`);
const button = (name) => page.getByRole("button", { name, exact: true });
const visible = (t) => page.getByText(t, { exact: false }).first().waitFor({ state: "visible" });
const body = () => page.evaluate(() => document.body.innerText);

async function signIn(token, startPath = "/") {
  await page.goto(mock.url + startPath);
  await field("Dev token").fill(token);
  await page.getByRole("button", { name: "Sign in" }).click();
  await page.getByRole("tab", { name: "Local mods" }).waitFor({ state: "visible" }).catch(() => visible("Local mods"));
}

test("mods_ui_organisation_off_hides_the_loader_and_says_why", async () => {
  mock.state.localMods = "off";
  await signIn("ann-token", "/settings/mods");
  await visible("Your organisation has turned local mods off");
  const text = await body();
  assert.ok(!text.includes("Quick search"), "no mod is listed");
  assert.ok(!text.includes("Turn all local mods off"), "no loader controls");
  assert.equal(await button("Local mods on").count(), 0);
});

test("mods_ui_first_load_asks_then_the_panel_searches_and_the_kill_switch_unloads", async () => {
  await signIn("ann-token", "/settings/mods");
  await visible("Quick search");
  assert.ok(!(await body()).includes("Local mods on"), "nothing runs before approval");
  await button("Review Quick search").click();
  await visible("This mod can use only what it declares below");
  await visible("Search the company knowledge you can read.");
  await button("Load on this device").click();
  await visible("Local mods on");
  await field("Search the knowledge").fill("customers");
  await button("Search").click();
  await visible("Northwind has 42 active customers");
  const reqs = mock.log.filter((r) => r.path.startsWith("/v1/search"));
  assert.equal(reqs.length, 1);
  assert.equal(reqs[0].path, "/v1/search?q=customers&limit=5");
  // The page's storage holds no token, and the approval is on this device.
  const stored = await page.evaluate(() => JSON.stringify({ ...localStorage }));
  assert.ok(!stored.includes("ann-token"));
  await button("Turn all local mods off").click();
  await visible("Local mods are switched off on this device");
  assert.ok(!(await body()).includes("Northwind has 42 active customers"));
  assert.equal(await page.getByText("Local mods on", { exact: true }).count(), 0);
});
