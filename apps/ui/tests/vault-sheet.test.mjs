// The Vault item sheet with a header that stays put (2026-12-11 review, top pick 1): the name, the sensitivity badge,
// one row of actions (Open, Share, Download, "..."), an optional preview slot, and tabs for Details, Versions and
// Access, with only the tab's body scrolling. Run with `node --test apps/ui/tests/vault-sheet.test.mjs` against the
// built app (`UI_OUT_DIR` overrides where), with the mock API. The first test needs neither the build nor a browser: it
// computes the contrast of the colours the header draws with, in the Iron Rain look, light and dark.
import test, { after, beforeEach, afterEach } from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { startMock } from "./mock-api.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const staticDir = process.env.UI_OUT_DIR ?? path.join(here, "..", ".nsh", "out", "KnowledgeOps");
const LONG = 20000;

// --- Contrast of what the header draws (no browser) ------------------------------------------------------------------

const shipped = JSON.parse(fs.readFileSync(path.join(here, "..", "theme.json"), "utf8")).cssVars;
const { IRON_RAIN } = await import(path.join(here, "..", "src", "ui", "ironRain.ts"));
const tokens = (mode) => ({ ...shipped[mode], ...IRON_RAIN[mode] });
const hex = (h) => {
  const s = h.replace("#", "");
  const full = s.length <= 4 ? [...s].map((c) => c + c).join("") : s;
  const n = (i) => parseInt(full.slice(i, i + 2), 16);
  return { r: n(0), g: n(2), b: n(4), a: full.length >= 8 ? n(6) / 255 : 1 };
};
const over = (f, b) => ({ r: f.r * f.a + b.r * (1 - f.a), g: f.g * f.a + b.g * (1 - f.a), b: f.b * f.a + b.b * (1 - f.a), a: 1 });
const lin = (v) => {
  const x = v / 255;
  return x <= 0.04045 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4;
};
const lum = (c) => 0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b);
const ratio = (a, b) => {
  const x = lum(a), y = lum(b);
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
};

test("vault_sheet_header_colours_meet_aa_in_iron_rain_light_and_dark", () => {
  const bad = [];
  for (const mode of ["light", "dark"]) {
    const t = tokens(mode);
    const c = (k) => hex(t[k]);
    const bg = c("bg");
    // The sheet is the strong glass over the page (or its opaque tint); a pane is the standard glass.
    const sheets = { "glass-strong": over(c("glass-strong"), bg), glass: over(c("glass"), bg), "glass-solid": over(c("glass-solid"), bg) };
    for (const [where, sheet] of Object.entries(sheets)) {
      const hover = over(c("surface-2"), sheet);
      const card = over(c("surface"), sheet);
      const checks = [
        // Text: the name and the selected tab (text), an unselected tab and the facts line (text-2), the "Access" link (accent).
        ["text on the sheet", c("text"), sheet, 4.5],
        ["text-2 (a tab) on the sheet", c("text-2"), sheet, 4.5],
        ["text-2 (a tab under the pointer) on surface-2", c("text-2"), hover, 4.5],
        ["accent text on the sheet", c("accent"), sheet, 4.5],
        // Badges: the sensitivity badge (warn on its tint) and the neutral ones (text-2 on surface-2).
        ["warn badge text on warn-soft", c("warn"), over(c("warn-soft"), sheet), 4.5],
        ["neutral badge text on surface-2", c("text-2"), hover, 4.5],
        // The confirmations under the actions: text on the warn and danger tints; the menu's Erase in danger.
        ["text on warn-soft (share confirmation)", c("text"), over(c("warn-soft"), sheet), 4.5],
        ["text on danger-soft (erase confirmation)", c("text"), over(c("danger-soft"), sheet), 4.5],
        ["danger text (menu) on surface", c("danger"), card, 4.5],
        // Control edges and icons: the outlined actions and "...", the gold bar under the selected tab.
        ["control edge on the sheet", c("control"), sheet, 3],
        ["control edge on a button's surface", c("control"), card, 3],
        ["gold tab bar on the sheet", c("accent"), sheet, 3],
        ["text-2 icon on the sheet", c("text-2"), sheet, 3],
      ];
      for (const [what, fg, on, min] of checks) {
        const r = ratio(fg, on);
        if (r < min) bad.push(`${mode} ${where}: ${what} ${r.toFixed(2)} < ${min}`);
      }
    }
  }
  assert.deepEqual(bad, [], bad.join("; "));
});

// --- In the browser ------------------------------------------------------------------------------------------------

const require = createRequire(import.meta.url);
const { chromium, devices } = require("playwright");
let mock, browser, ctx, page;

// Started by the first browser test, so the contrast test above runs without a build or a browser.
async function ready() {
  mock ??= await startMock({ staticDir });
  browser ??= await chromium.launch();
}
after(async () => {
  await browser?.close();
  await mock?.close();
});
beforeEach(async () => {
  mock?.reset();
});
afterEach(async () => {
  await ctx?.close();
  ctx = undefined;
});

const button = (name, pg = page) => pg.getByRole("button", { name, exact: true });
const tab = (name, pg = page) => pg.getByRole("tab", { name, exact: true });
const menuItem = (name, pg = page) => pg.locator(`[role^="menuitem"][aria-label="${name}"]`);
const field = (pg, label) => pg.locator(`input[aria-label="${label}"], textarea[aria-label="${label}"]`);
const header = (pg = page) => pg.getByRole("group", { name: "File header", exact: true });
const visible = (t, pg = page) => pg.getByText(t, { exact: false }).first().waitFor({ state: "visible" });
const until = async (fn, what, pg = page) => {
  for (let i = 0; i < 200; i++) {
    if (await fn()) return;
    await pg.waitForTimeout(50);
  }
  assert.fail(`timed out waiting for ${what}`);
};
const requests = (method, p) => mock.log.filter((r) => r.method === method && (typeof p === "string" ? r.path === p : p.test(r.path)));
/** The largest scroll offset of any element: how far the sheet's body was scrolled. */
const scrolled = (pg = page) => pg.evaluate(() => Math.max(0, ...[...document.querySelectorAll("*")].map((e) => e.scrollTop)));

/** Ann's own document, long enough to scroll, with four versions and a note on each. */
async function longDoc() {
  await ready();
  const part = (i) => `## Part ${i}\n\nThe list price for tier ${i} moves by ${i * 2}% in the fourth quarter. Discounts above 15% need a lead's approval.\n`;
  const text = (n) => `# Q4 pricing plan\n\n${Array.from({ length: 10 + n * 8 }, (_, i) => part(i + 1)).join("\n")}`;
  return mock.addDoc({ id: "f-plan", name: "Q4 pricing plan.md", kind: "markdown", uploader: "person-ann", placement: "personal",
    versions: [text(1), text(2), text(3), text(4)], notes: ["First draft", "Added tiers", "Numbers from finance", "Final for review"] });
}

async function open(kind, token, at) {
  await ready();
  ctx = await browser.newContext(kind === "phone" ? { ...devices["iPhone 13"] } : { viewport: { width: 1280, height: 800 }, deviceScaleFactor: 2 });
  page = await ctx.newPage();
  page.setDefaultTimeout(LONG);
  await page.goto(mock.url + at);
  await field(page, "Dev token").fill(token);
  await page.getByRole("button", { name: "Sign in" }).click();
  await page.getByRole("region", { name: "File" }).first().waitFor({ state: "visible" });
  await header().waitFor({ state: "visible" });
}

/** The boxes of the header's parts that must be on the first screen, by name. */
async function headerBoxes(names) {
  const out = {};
  for (const [name, loc] of names) out[name] = await loc.boundingBox();
  return out;
}
/** Waits until the sheet has finished moving in: the same boxes twice, 150 ms apart. */
async function settledBoxes(names, pg = page) {
  let last = await headerBoxes(names);
  for (let i = 0; i < 40; i++) {
    await pg.waitForTimeout(150);
    const now = await headerBoxes(names);
    if (JSON.stringify(now) === JSON.stringify(last)) return now;
    last = now;
  }
  assert.fail("the sheet never stopped moving");
}

test("vault_sheet_phone_header_actions_and_tabs_are_on_the_first_screen_44pt_and_stay_while_the_body_scrolls", async () => {
  const id = await longDoc();
  await open("phone", "ann-token", `/vault/${id}`);
  const vh = 844;
  await tab("Details").waitFor({ state: "visible" });
  await visible("Part 3");
  const parts = [
    ["Close file", button("Close file")],
    ["Open", button("Open beside a conversation")],
    ["Share", button("Share")],
    ["Download", button("Download the original")],
    ["More actions", button("More actions")],
    ["Details", tab("Details")],
    ["Versions", tab("Versions")],
    ["Access", tab("Access")],
  ];
  const before = await settledBoxes(parts);
  for (const [name, b] of Object.entries(before)) {
    assert.ok(b, `${name} is not drawn`);
    assert.ok(b.y >= 0 && b.y + b.height <= vh, `${name} is off the first screen: ${JSON.stringify(b)}`);
  }
  // Tap targets: 44 points on a phone, Share (the shared AudiencePicker's button) included.
  for (const name of ["Close file", "Open", "Share", "Download", "More actions", "Details", "Versions", "Access"]) {
    const b = before[name];
    assert.ok(b.width >= 43.5 && b.height >= 43.5, `${name} is ${b.width}x${b.height}`);
  }
  // The actions are one row, and the tabs sit under them in the top half of the screen.
  const rowY = [before.Open.y, before.Share.y, before.Download.y, before["More actions"].y].map((y) => Math.round(y));
  assert.ok(Math.max(...rowY) - Math.min(...rowY) <= 6, `the actions are not one row: ${rowY}`);
  assert.ok(before.Details.y + before.Details.height < vh * 0.6, `the tabs are low on the screen: ${JSON.stringify(before.Details)}`);
  // The sheet is one screen tall: the page itself does not scroll.
  const sheet = await page.getByRole("region", { name: "File" }).first().boundingBox();
  assert.ok(sheet.height <= vh + 1, `the sheet is taller than the screen: ${sheet.height}`);
  // Scroll the Details body to its foot: the header and the tabs stay where they were.
  const headBefore = await header().boundingBox();
  await page.mouse.move(195, Math.min(vh - 60, before.Details.y + before.Details.height + 200));
  for (let i = 0; i < 30; i++) await page.mouse.wheel(0, 900);
  // The body scrolls to its foot (on a 390 by 844 phone that is about 1,200 pixels down).
  await until(async () => (await scrolled()) > 600, "the Details body to scroll");
  await page.getByText("What the company learned from it").first().waitFor({ state: "visible" });
  const learned = await page.getByText("What the company learned from it").first().boundingBox();
  assert.ok(learned.y > before.Details.y && learned.y < vh, `the foot of Details is not in view: ${JSON.stringify(learned)}`);
  const headAfter = await header().boundingBox();
  assert.ok(Math.abs(headAfter.y - headBefore.y) <= 1 && Math.abs(headAfter.height - headBefore.height) <= 1, `the header moved: ${JSON.stringify(headBefore)} -> ${JSON.stringify(headAfter)}`);
  const after = await headerBoxes(parts);
  for (const [name, b] of Object.entries(after)) assert.ok(Math.abs(b.y - before[name].y) <= 1, `${name} moved while the body scrolled: ${before[name].y} -> ${b.y}`);
  // A tab change starts its body at the top.
  await tab("Versions").click();
  await page.locator('[role="row"][aria-label="Version 4, current"]').waitFor({ state: "visible" });
  await tab("Details").click();
  await page.getByText("Q4 pricing plan").first().waitFor({ state: "visible" });
  await until(async () => (await scrolled()) < 50, "the Details body back at its top");
});

test("vault_sheet_desktop_side_panel_keeps_its_header_while_the_body_scrolls", async () => {
  const id = await longDoc();
  await open("desktop", "ann-token", `/vault/${id}`);
  const pane = await page.getByRole("region", { name: "File" }).first().boundingBox();
  // A side panel to the right of the list, as tall as the window at most.
  assert.ok(pane.x > 300 && pane.height <= 800, `not a side panel: ${JSON.stringify(pane)}`);
  await page.getByRole("button", { name: "Open Q4 pricing plan.md", exact: true }).waitFor({ state: "visible" });
  const headBefore = await header().boundingBox();
  const more = await button("More actions").boundingBox();
  assert.ok(more.x >= pane.x && more.x + more.width <= pane.x + pane.width + 1, "the actions are outside the pane");
  await page.mouse.move(pane.x + pane.width / 2, pane.y + pane.height - 80);
  for (let i = 0; i < 30; i++) await page.mouse.wheel(0, 900);
  await until(async () => (await scrolled()) > 1500, "the pane's body to scroll");
  await page.getByText("What the company learned from it").first().waitFor({ state: "visible" });
  const headAfter = await header().boundingBox();
  assert.ok(Math.abs(headAfter.y - headBefore.y) <= 1, `the header moved: ${headBefore.y} -> ${headAfter.y}`);
  await button("Download the original").waitFor({ state: "visible" });
  await tab("Access").waitFor({ state: "visible" });
});

test("vault_sheet_versions_tab_lists_a_documents_versions_and_opens_one_over_the_document_in_details", async () => {
  const id = await longDoc();
  await open("desktop", "ann-token", `/vault/${id}`);
  assert.equal(requests("GET", `/v1/files/${id}/versions`).length, 0, "the versions were asked for before the tab");
  await tab("Versions").click();
  assert.equal(await tab("Versions").getAttribute("aria-selected"), "true");
  for (const n of [4, 3, 2, 1]) await page.locator(`[role="row"][aria-label="Version ${n}${n === 4 ? ", current" : ""}"]`).waitFor({ state: "visible" });
  await visible("Numbers from finance");
  assert.equal(requests("GET", `/v1/files/${id}/versions`).length, 1);
  // The current version has no Compare or Restore; an older one has both.
  assert.equal(await button("Compare version 4 with the current one").count(), 0);
  await button("Restore version 2").waitFor({ state: "visible" });
  // Compare shows in Details, over the document, with both sides.
  await button("Compare version 1 with the current one").click();
  await until(async () => (await tab("Details").getAttribute("aria-selected")) === "true", "Details to be selected");
  await button("Close the version").waitFor({ state: "visible" });
  await button("Close the version").click();
  // Restore from the tab: a new version with the old text, nothing rewritten.
  await tab("Versions").click();
  await button("Restore version 2").click();
  await until(() => requests("POST", `/v1/files/${id}/versions/2/restore`).length === 1, "the restore");
  assert.equal(requests("POST", `/v1/files/${id}/versions/2/restore`)[0].body.base_version, 4);
  await page.locator('[role="row"][aria-label="Version 5, current"]').waitFor({ state: "visible" });
  assert.equal(mock.state.files.find((f) => f.id === id).doc.versions.length, 5, "history is not rewritten");
});

test("vault_sheet_a_file_that_is_not_a_document_keeps_one_version_and_has_no_open", async () => {
  await open("desktop", "ann-token", "/vault/f-draft");
  assert.equal(await button("Open beside a conversation").count(), 0, "a file that is not a document offers Open");
  await tab("Versions").click();
  await page.locator('[role="row"][aria-label="Version 1, current"]').waitFor({ state: "visible" });
  await visible("keeps the one version that was added");
  assert.equal(requests("GET", "/v1/files/f-draft/versions").length, 0, "the versions of an upload were asked for");
});

test("vault_sheet_access_tab_and_the_badges_say_who_can_see_it_and_its_labels", async () => {
  await open("desktop", "lea-token", "/vault/f-salary");
  await page.locator('[aria-label="Sensitivity labels: confidential"]').waitFor({ state: "visible" });
  await page.locator('[aria-label="Who can see it: Everyone in the company"]').waitFor({ state: "visible" });
  // Details says who can see it in a line and links to Access.
  await visible("Who can see it");
  await button("Show who can see it and its labels").click();
  assert.equal(await tab("Access").getAttribute("aria-selected"), "true");
  await visible("only those cleared for: confidential");
  await visible("Only people cleared for every label see the file");
  await visible("no one left to share it with");
  await ctx.close();
  await open("desktop", "ann-token", "/vault/f-policy");
  await page.locator('[aria-label="Sensitivity: no labels"]').waitFor({ state: "visible" });
});

test("vault_sheet_every_action_is_still_reachable_from_the_header_or_a_tab", async () => {
  await open("desktop", "ann-token", "/vault/f-draft");
  // Share: the searchable list opens from the header, and the confirmation shows under the actions.
  await button("Share").click();
  await field(page, "Search teams").waitFor({ state: "visible" });
  await button("Share with the Sales team").click();
  await page.getByRole("group", { name: "Confirm sharing" }).waitFor({ state: "visible" });
  const confirm = await page.getByRole("group", { name: "Confirm sharing" }).boundingBox();
  const tabs = await tab("Details").boundingBox();
  assert.ok(confirm.y < tabs.y, "the share confirmation is not under the actions");
  await button("Confirm sharing with the Sales team").click();
  await visible("Shared with the Sales team");
  await until(async () => (await tab("Access").getAttribute("aria-selected")) === "true", "Access after sharing");
  await visible("People in the Sales team, and admins");
  // Download: a one-time link.
  const popup = ctx.waitForEvent("page");
  await button("Download the original").click();
  await popup;
  assert.equal(requests("POST", "/v1/files/f-draft/download-link").length, 1);
  // "...": labels (opens Access with the field) and erase (asks under the actions).
  await tab("Details").click();
  await button("More actions").click();
  await menuItem("Change labels").waitFor({ state: "visible" });
  await menuItem("Erase Draft pricing.csv").waitFor({ state: "visible" });
  await menuItem("Change labels").click();
  await until(async () => (await tab("Access").getAttribute("aria-selected")) === "true", "Access for the labels");
  await field(page, "Labels, separated by commas").waitFor({ state: "visible" });
  await button("Cancel").click();
  await button("More actions").click();
  await menuItem("Erase Draft pricing.csv").click();
  await page.getByRole("group", { name: "Confirm erase" }).waitFor({ state: "visible" });
  await button("Keep it").click();
  assert.equal(requests("DELETE", "/v1/files/f-draft").length, 0);
  // Details: the text, views (and adding one), where it is attached and what was learned.
  await tab("Details").click();
  await visible("Text read from the file");
  await visible("What people think of it");
  await button("Add your view").waitFor({ state: "visible" });
  await visible("Where it is attached");
  await visible("What the company learned from it");
});

test("vault_sheet_draws_no_preview_until_one_is_given", async () => {
  await open("phone", "ann-token", "/vault/f-draft");
  assert.equal(await page.getByRole("region", { name: "Preview", exact: true }).count(), 0);
});
