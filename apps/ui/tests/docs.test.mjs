// Playwright checks for answer blocks and Vault documents (spec 0207). Run with `node tests/run.mjs`.
// Each test gets a fresh browser context and a reset mock API (the mock speaks the server's wire formats).
import test, { before, after, beforeEach, afterEach } from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { startMock, Q } from "./mock-api.mjs";
import { assertNoOverflow } from "./overflow.mjs";
import { forceNarrowMeasure } from "./forced.mjs";

const require = createRequire(import.meta.url);
const { chromium, devices } = require("playwright");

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

const shot = (pg, name) => pg.screenshot({ path: path.join(shotDir, name) });
const field = (pg, label) => pg.locator(`input[aria-label="${label}"], textarea[aria-label="${label}"]`);
const composer = (pg = page) => field(pg, "Question");
const button = (name, pg = page) => pg.getByRole("button", { name, exact: true });
const requests = (method, re) => mock.log.filter((r) => r.method === method && re.test(r.path));
const until = async (fn, what) => {
  for (let i = 0; i < 200; i++) {
    if (await fn()) return;
    await page.waitForTimeout(50);
  }
  assert.fail(`timed out waiting for ${what}`);
};
const shows = (pg, t) => pg.getByText(t, { exact: false }).first().waitFor({ state: "visible" });
const body = (pg = page) => pg.evaluate(() => document.body.innerText);

async function signIn(token, startPath = "/", pg = page) {
  await pg.goto(mock.url + startPath);
  await field(pg, "Dev token").fill(token);
  await pg.getByRole("button", { name: "Sign in" }).click();
  await button("New question", pg).first().waitFor({ state: "visible" }).catch(async () => {
    await button("More", pg).waitFor({ state: "visible" });
  });
}
/** Asks a question and waits for the answer to be whole. */
async function askAndWait(q, pg = page, waitFor = "Sources") {
  mock.releaseAsk();
  await composer(pg).fill(q);
  await pg.keyboard.press("Enter");
  await pg.getByText(waitFor, { exact: false }).first().waitFor({ state: "visible" });
  await pg.waitForTimeout(500);
}
async function phone(width, height = 852, extra = {}) {
  const c = await browser.newContext({ viewport: { width, height }, deviceScaleFactor: 3, isMobile: true, hasTouch: true, ...extra });
  await forceNarrowMeasure(c);
  const pg = await c.newPage();
  pg.setDefaultTimeout(LONG);
  return { c, pg };
}
/** A picture of the last block of a kind on the page (a block's frame is a group named "<type>: <title>"). */
const blockShot = async (pg, type, name) => {
  const el = pg.locator(`[aria-label^="${type}: "]`).last();
  await el.scrollIntoViewIfNeeded();
  await pg.waitForTimeout(300);
  await el.screenshot({ path: path.join(shotDir, name) });
};

test("blocks_a_table_is_drawn_with_typed_cells_and_sorts", async () => {
  await signIn("ann-token");
  await askAndWait(Q.table, page, "Close module comparison");
  await blockShot(page, "table", "block-table.png");
  const t = await body();
  for (const s of ["Vendor", "Northbeam", "$2,100", "31%", "250", "90 days"]) assert.ok(t.includes(s), `missing ${s}: ${t}`);
  assert.ok(!t.includes('"type":"table"'), "raw JSON shown");
  assert.ok(!t.includes("```"), "the fence shows");
});
const yOf = async (pg, t) => (await pg.getByText(t, { exact: true }).first().boundingBox()).y;

test("blocks_sort_by_tapping_a_header", async () => {
  await signIn("ann-token");
  await askAndWait(Q.table, page, "Close module comparison");
  const order = async () => {
    const ys = [];
    for (const n of ["Northbeam", "Quillstone", "Ledgerly"]) ys.push([n, await yOf(page, n)]);
    return ys.sort((a, b) => a[1] - b[1]).map((x) => x[0]);
  };
  assert.deepEqual(await order(), ["Northbeam", "Quillstone", "Ledgerly"]);
  await button("Sort by Price (25-user team)").click();
  await page.waitForTimeout(300);
  assert.deepEqual(await order(), ["Ledgerly", "Quillstone", "Northbeam"], "ascending by price");
  await button("Sort by Price (25-user team), ascending").click();
  await page.waitForTimeout(300);
  assert.deepEqual(await order(), ["Northbeam", "Quillstone", "Ledgerly"], "descending by price");
  await button("Sort by Vendor").click();
  await page.waitForTimeout(300);
  assert.deepEqual(await order(), ["Ledgerly", "Northbeam", "Quillstone"], "text sorts by letters");
  await blockShot(page, "table", "block-table-sorted.png");
});

test("blocks_a_chart_is_drawn_and_switches_to_a_table", async () => {
  await signIn("ann-token");
  await askAndWait(Q.chart, page, "Ledgerline 2025 revenue by region");
  await blockShot(page, "chart", "block-chart-bar.png");
  const t = await body();
  assert.ok(t.includes("North America") && t.includes("Revenue"), t);
  assert.ok(!t.includes('"series"'), "raw JSON shown");
  await page.getByRole("tab", { name: "Table", exact: true }).click();
  await page.waitForTimeout(400);
  await page.locator('[aria-label="Table: Ledgerline 2025 revenue by region"]').first().waitFor({ state: "visible" });
  const t2 = await body();
  assert.ok(t2.includes("$9,800,000") || t2.includes("9,800,000"), `values missing: ${t2}`);
  await blockShot(page, "chart", "block-chart-as-table.png");
  await page.getByRole("tab", { name: "Chart", exact: true }).click();
  await page.locator('[aria-label="Chart: Ledgerline 2025 revenue by region"]').first().waitFor({ state: "visible" });
});

test("blocks_line_pie_figures_and_steps_are_drawn", async () => {
  await signIn("ann-token");
  await askAndWait(Q.line, page, "Orders per month");
  assert.ok((await body()).includes("Wholesale") && (await body()).includes("Restaurants"), "legend names");
  await blockShot(page, "chart", "block-chart-line.png");
  await askAndWait(Q.pie, page, "Revenue by segment");
  await blockShot(page, "chart", "block-chart-pie.png");
  assert.ok((await body()).includes("Retail"), "pie legend");
  await askAndWait(Q.figures, page, "Headline numbers");
  const t = await body();
  for (const s of ["Payment term", "Net 30", "99.9%", "+0.1 pt", "4 hours"]) assert.ok(t.includes(s), `figures lack ${s}`);
  await blockShot(page, "figures", "block-figures.png");
  await askAndWait(Q.steps, page, "Vendor onboarding");
  const t2 = await body();
  for (const s of ["Collect the vendor's W-9", "Standard term is net 30 from the invoice date"]) assert.ok(t2.includes(s), `steps lack ${s}`);
  await blockShot(page, "steps", "block-steps.png");
});

test("blocks_an_unclosed_block_shows_a_quiet_placeholder_never_json", async () => {
  await signIn("ann-token");
  await askAndWait(Q.partial, page, "Here is the comparison");
  await page.locator('[aria-label="A table is being written"]').first().waitFor({ state: "visible" });
  const t = await body();
  assert.ok(!t.includes('"type"') && !t.includes("ko:table") && !t.includes("```") && !t.includes("Close module comp"), `raw block text shown: ${t}`);
  await page.screenshot({ path: path.join(shotDir, "block-being-written.png") });
});

test("blocks_an_invalid_or_unknown_fence_shows_nothing", async () => {
  await signIn("ann-token");
  await askAndWait(Q.badFence, page, "That is all");
  const t = await body();
  for (const s of ["ko:", "scatter", '"columns"', "```"]) assert.ok(!t.includes(s), `shows ${s}: ${t}`);
  assert.ok(t.includes("Here is the figure") && t.includes("And a second one"), "the prose around stays");
});

test("blocks_a_block_cites_through_the_same_evidence_as_text", async () => {
  await signIn("ann-token");
  await askAndWait(Q.table, page, "Close module comparison");
  const chip = page.getByRole("button", { name: /^Source 1\b/ }).first();
  await chip.waitFor({ state: "visible" });
  await chip.click();
  await shows(page, "Northwind has 42 active customers");
});

// --- Save to the Vault --------------------------------------------------------------------------------------

const menuItem = (pg, name) => pg.getByRole("menuitem", { name, exact: true });
const docPosts = () => mock.log.filter((r) => r.method === "POST" && r.path === "/v1/files/documents");
/** Presses Save in the sheet and waits for the sheet to be gone (focus returns to the page when it has closed). */
async function saveIt(pg) {
  await button("Save document", pg).click();
  await field(pg, "Name").waitFor({ state: "detached" }).catch(() => undefined);
  await pg.waitForTimeout(600);
}
const sheet = (pg) => pg.locator('[aria-label="Save to the Vault"]').first();

test("save_the_whole_answer_as_a_markdown_document_with_its_origin", async () => {
  await signIn("ann-token");
  await askAndWait(Q.table, page, "Close module comparison");
  await button("Answer menu").click();
  await menuItem(page, "Save to the Vault").click();
  await field(page, "Name").waitFor({ state: "visible" });
  assert.ok((await field(page, "Name").inputValue()).startsWith("Compare Northbeam"), "the name is suggested from the question");
  await page.waitForTimeout(500);
  await shot(page, "save-sheet.png");
  await field(page, "Note (optional)").fill("For the vendor review");
  await saveIt(page);
  await until(() => docPosts().length === 1, "the document to be created");
  const b = docPosts()[0].body;
  assert.equal(b.kind, "markdown");
  assert.equal(b.note, "For the vendor review");
  assert.equal(b.placement, "personal");
  assert.ok(b.origin.thread && b.origin.message, `origin ${JSON.stringify(b.origin)}`);
  assert.ok(b.text.includes("| Vendor |") || b.text.includes("Vendor"), `the block is saved as its Markdown fallback: ${b.text}`);
  assert.ok(!b.text.includes("```ko:"), "no raw block fence in the document");
  await page.getByRole("button", { name: /^Saved in the Vault: / }).first().waitFor({ state: "visible" });
});

test("save_a_table_block_as_csv_and_a_chart_block_as_json", async () => {
  await signIn("ann-token");
  await askAndWait(Q.table, page, "Close module comparison");
  await button("Close module comparison: menu").click();
  await menuItem(page, "Save to the Vault").click();
  await saveIt(page);
  await until(() => docPosts().length === 1, "the table document");
  assert.equal(docPosts()[0].body.kind, "table");
  assert.ok(docPosts()[0].body.text.startsWith("Vendor,Price"), `csv: ${docPosts()[0].body.text}`);
  assert.ok(docPosts()[0].body.text.includes("Northbeam"), "rows are saved");
  await askAndWait(Q.chart, page, "Ledgerline 2025 revenue by region");
  await button("Ledgerline 2025 revenue by region: menu").click();
  await menuItem(page, "Save to the Vault").click();
  await saveIt(page);
  await until(() => docPosts().length === 2, "the chart document");
  const c = docPosts()[1].body;
  assert.equal(c.kind, "chart");
  assert.equal(JSON.parse(c.text).kind, "bar");
  assert.equal(JSON.parse(c.text).title, "Ledgerline 2025 revenue by region");
  // Figures and steps are saved as Markdown.
  await askAndWait(Q.steps, page, "Vendor onboarding");
  await button("Vendor onboarding: menu").click();
  await menuItem(page, "Save to the Vault").click();
  await saveIt(page);
  await until(() => docPosts().length === 3, "the steps document");
  assert.equal(docPosts()[2].body.kind, "markdown");
  assert.ok(docPosts()[2].body.text.includes("1. "), docPosts()[2].body.text);
});

test("save_to_a_team_and_a_saved_chip_opens_the_document", async () => {
  await signIn("ann-token");
  await askAndWait(Q.figures, page, "Headline numbers");
  await button("Headline numbers: menu").click();
  await menuItem(page, "Save to the Vault").click();
  await button("Save document").waitFor({ state: "visible" });
  assert.ok((await body()).includes("Where it goes"));
  await saveIt(page);
  await until(() => docPosts().length === 1, "save");
  await page.getByRole("button", { name: /^Saved in the Vault: / }).first().click();
  await until(() => /\/vault\/f-/.test(page.url()), "the Vault to open the document");
  await shows(page, "Version 1");
});

test("save_new_document_in_the_vault_for_each_kind", async () => {
  await signIn("ann-token", "/vault");
  await button("New document").click();
  await field(page, "Name").fill("Meeting notes");
  await saveIt(page);
  await until(() => docPosts().length === 1, "markdown");
  assert.equal(docPosts()[0].body.kind, "markdown");
  assert.equal(docPosts()[0].body.origin, undefined);
  await shows(page, "Version 1");
  await button("New document").click();
  await page.getByRole("tab", { name: "Table", exact: true }).click();
  await field(page, "Name").fill("Price list");
  await saveIt(page);
  await until(() => docPosts().length === 2, "table");
  assert.equal(docPosts()[1].body.kind, "table");
  await page.getByLabel("Table data").first().waitFor({ state: "visible" });
  await button("New document").click();
  await page.getByRole("tab", { name: "Chart", exact: true }).click();
  await field(page, "Name").fill("Sales chart");
  await saveIt(page);
  await until(() => docPosts().length === 3, "chart");
  assert.equal(JSON.parse(docPosts()[2].body.text).type, "chart");
  await page.locator('[aria-label="Chart preview"]').first().waitFor({ state: "visible" });
});

// --- The document view ----------------------------------------------------------------------------------------

const saves = () => mock.log.filter((r) => r.method === "PUT" && /\/text$/.test(r.path));
const MD = ["# Plan\n\nFirst draft.", "# Plan\n\nSecond draft.\n\n- one", "# Plan\n\nThird draft.\n\n- one\n- two"];

test("doc_edit_a_markdown_document_and_save_a_version_with_base_version", async () => {
  const id = mock.addDoc({ name: "Plan.md", kind: "markdown", versions: [MD[0]] });
  await signIn("ann-token", `/vault/${id}`);
  await shows(page, "Version 1");
  const ed = page.locator('textarea[aria-label="Document text"]').first();
  await ed.waitFor({ state: "attached" });
  assert.ok(!(await body()).includes("Unsaved changes"));
  await ed.fill("# Plan\n\nEdited by hand.");
  await shows(page, "Unsaved changes");
  await page.waitForTimeout(400);
  await shot(page, "doc-view-desktop.png");
  await field(page, "Note about this version (optional)").fill("Reworded");
  await button("Save version").click();
  await until(() => saves().length === 1, "the save");
  assert.equal(saves()[0].body.base_version, 1);
  assert.equal(saves()[0].body.note, "Reworded");
  assert.match(saves()[0].body.text, /Edited by hand/);
  await shows(page, "Version 2");
  assert.ok(!(await body()).includes("Unsaved changes"), "the mark goes after a save");
  await ed.fill("# Plan\n\nEdited again.");
  await button("Save version").click();
  await until(() => saves().length === 2, "the second save");
  assert.equal(saves()[1].body.base_version, 2);
});

test("doc_unsaved_changes_survive_closing_the_document", async () => {
  const id = mock.addDoc({ name: "Plan.md", kind: "markdown", versions: [MD[0]] });
  await signIn("ann-token", `/vault/${id}`);
  const ed = page.locator('textarea[aria-label="Document text"]').first();
  await ed.waitFor({ state: "attached" });
  await ed.fill("# Plan\n\nNot saved yet.");
  await shows(page, "Unsaved changes");
  await button("Close file").click();
  await page.waitForTimeout(400);
  // A new page load: the token lives in memory only, so sign in again; the draft comes back from the device's storage.
  await signIn("ann-token", `/vault/${id}`);
  await shows(page, "Your unsaved changes from before were kept");
  assert.equal(saves().length, 0, "nothing was saved");
  await button("Revert changes").click();
  await shows(page, "Your changes were dropped");
});

test("doc_a_table_grid_edits_cells_rows_columns_and_pastes", async () => {
  const id = mock.addDoc({ name: "Prices.csv", kind: "table", versions: ["sku,name,price\nA1,Widget,10\nB2,Gadget,20\n"] });
  await signIn("ann-token", `/vault/${id}`);
  await field(page, "Row 1, name").waitFor({ state: "visible" });
  await field(page, "Row 1, name").fill("Widget XL");
  await button("Add row").click();
  await field(page, "Row 3, name").fill("Gizmo");
  await button("Add column").click();
  await field(page, "Column 4 name").fill("owner");
  await field(page, "Row 1, owner").fill("Ann");
  await button("Remove row 2").click();
  await button("Save version").click();
  await until(() => saves().length === 1, "the save");
  const csv = saves()[0].body.text;
  assert.ok(csv.includes("Widget XL") && csv.includes("owner") && !csv.includes("Gadget") && csv.includes("Gizmo"), csv);
  // A paste from a spreadsheet: tabs between cells.
  await button("Paste from a spreadsheet").click();
  await field(page, "Pasted cells").fill("a\tb\n1\t2\n3\t4");
  await button("Replace the table with the pasted cells").click();
  await field(page, "Row 2, b").waitFor({ state: "visible" });
  assert.equal(await field(page, "Row 2, b").inputValue(), "4");
  await shot(page, "doc-table-desktop.png");
});

test("doc_a_cell_that_does_not_fit_its_column_type_is_marked", async () => {
  const id = mock.addDoc({ name: "Prices.csv", kind: "table", versions: ["sku,price\nA1,10\nB2,20\n"] });
  await signIn("ann-token", `/vault/${id}`);
  await field(page, "Row 1, price").waitFor({ state: "visible" });
  await button("Column 2 type: Number").waitFor({ state: "visible" });
  await field(page, "Row 1, price").fill("ten");
  await shows(page, "1 cell does not fit the type of its column");
  await field(page, "Row 1, price").fill("11");
  await page.waitForTimeout(300);
  assert.ok(!(await body()).includes("does not fit the type"), "the mark goes when the cell fits");
});

test("doc_a_chart_document_shows_the_drawing_and_updates_as_you_edit", async () => {
  const chart = JSON.stringify({ ...(await import("./mock-api.mjs")).BLOCKS.chart, cite: undefined });
  const id = mock.addDoc({ name: "Revenue.chart.json", kind: "chart", versions: [chart] });
  await signIn("ann-token", `/vault/${id}`);
  await page.locator('[aria-label="Chart preview"]').first().waitFor({ state: "visible" });
  assert.equal(await field(page, "Title").inputValue(), "Ledgerline 2025 revenue by region");
  await shows(page, "Revenue (USD)");
  await field(page, "Title").fill("Revenue by region, 2025");
  await page.getByRole("tab", { name: "Line", exact: true }).click();
  await field(page, "Unit of Revenue").fill("EUR");
  await field(page, "Row 1, Revenue").fill("5000000");
  await page.waitForTimeout(400);
  await shows(page, "Values in EUR");
  await shot(page, "doc-chart-desktop.png");
  await button("Save version").click();
  await until(() => saves().length === 1, "the save");
  const saved = JSON.parse(saves()[0].body.text);
  assert.equal(saved.kind, "line");
  assert.equal(saved.title, "Revenue by region, 2025");
  assert.equal(saved.series[0].unit, "EUR");
  assert.equal(saved.series[0].values[0], 5000000);
  // A value that is not a number is said, and nothing invalid is saved.
  await field(page, "Row 1, Revenue").fill("lots");
  await shows(page, "is not a number");
});

test("doc_a_version_conflict_offers_their_version_mine_on_top_or_discard", async () => {
  const id = mock.addDoc({ name: "Plan.md", kind: "markdown", versions: [MD[0]] });
  await signIn("ann-token", `/vault/${id}`);
  const ed = page.locator('textarea[aria-label="Document text"]').first();
  await ed.waitFor({ state: "attached" });
  await ed.fill("# Plan\n\nMy edit.");
  mock.saveElsewhere(id, "# Plan\n\nLea was here.");
  await button("Save version").click();
  await shows(page, "Someone saved version 2 meanwhile");
  assert.equal(saves().length, 1);
  assert.equal(saves()[0].body.base_version, 1);
  await page.waitForTimeout(400);
  await shot(page, "doc-conflict.png");
  await button("See their version").click();
  await shows(page, "Their version 2");
  await shows(page, "Lea was here");
  await button("Save mine as the next version").click();
  await until(() => saves().length === 2, "the second save");
  assert.equal(saves()[1].body.base_version, 2);
  assert.match(saves()[1].body.text, /My edit/);
  await shows(page, "Version 3");
  // Discard mine.
  mock.saveElsewhere(id, "# Plan\n\nLea again.");
  await ed.fill("# Plan\n\nMine again.");
  await button("Save version").click();
  await shows(page, "Someone saved version 4 meanwhile");
  await button("Discard mine").click();
  await shows(page, "Your changes were dropped");
  await shows(page, "Version 4");
  await shows(page, "Lea again");
});

test("doc_versions_list_open_compare_restore_and_a_version_that_is_gone", async () => {
  const id = mock.addDoc({ name: "Plan.md", kind: "markdown", versions: MD, notes: ["First", "Added a point", null] });
  await signIn("ann-token", `/vault/${id}`);
  await shows(page, "Version 3");
  await button("Show the versions").click();
  await shows(page, "Added a point");
  for (const s of ["Version 1", "Version 2", "Current"]) await shows(page, s);
  await page.waitForTimeout(400);
  await shot(page, "doc-versions.png");
  await button("Open version 1").click();
  await shows(page, "Version 1, read only");
  await shows(page, "First draft");
  await button("Compare with current").click();
  await shows(page, "lines differ");
  const t = await body();
  assert.ok(t.includes("Third draft") && t.includes("First draft"), "both sides of the change show");
  await button("Close the version").click();
  await button("Compare version 2 with the current one").click();
  await shows(page, "Compared with the current version 3");
  await button("Close the version").click();
  mock.dropVersion(id, 1);
  await button("Open version 1").click();
  await shows(page, "no longer kept");
  await button("Restore version 2").click();
  await until(() => requests("POST", /\/versions\/2\/restore$/).length === 1, "the restore");
  assert.equal(requests("POST", /\/versions\/2\/restore$/)[0].body.base_version, 3);
  await shows(page, "Version 2 was restored as version 4");
  await shows(page, "Second draft");
  assert.equal(mock.state.files.find((f) => f.id === id).doc.versions.length, 4, "history is not rewritten");
});

test("doc_compare_marks_changed_cells_in_a_table", async () => {
  const id = mock.addDoc({ name: "Prices.csv", kind: "table", versions: ["sku,price\nA1,10\nB2,20\n", "sku,price\nA1,12\nB2,20\nC3,30\n"] });
  await signIn("ann-token", `/vault/${id}`);
  await button("Show the versions").click();
  await button("Compare version 1 with the current one").click();
  await shows(page, "cells differ");
  await page.locator('[aria-label^="Changed from"]').first().waitFor({ state: "visible" });
  await shot(page, "doc-compare-table.png");
});

test("doc_not_editable_says_why_and_shows_it_read_only", async () => {
  // Someone else's document: only its owner or an admin can edit.
  const mine = mock.addDoc({ name: "Lea's plan.md", kind: "markdown", uploader: "person-lea", placement: "company", versions: [MD[0]] });
  await signIn("ann-token", `/vault/${mine}`);
  await shows(page, "Only the person who made this document, or an admin, can edit it");
  await shows(page, "Read only");
  assert.equal(await page.locator('textarea[aria-label="Document text"]').count(), 0, "no editor");
  assert.equal(await button("Save version").count(), 0);
  await shows(page, "First draft");
  // A file that is not text.
  const pdf = mock.addDoc({ name: "Scan.pdf", mime: "application/pdf", upload: true, editable: false, versions: ["scanned text"] });
  await signIn("ann-token", `/vault/${pdf}`);
  await shows(page, "so it cannot be edited here");
});

test("doc_provenance_links_back_to_the_chat", async () => {
  await signIn("ann-token");
  await askAndWait(Q.figures, page, "Headline numbers");
  await button("Answer menu").click();
  await menuItem(page, "Save to the Vault").click();
  await saveIt(page);
  await page.getByRole("button", { name: /^Saved in the Vault: / }).first().click();
  await button("Made from a chat: open the conversation").click();
  await until(() => /\/t\//.test(page.url()), "the thread");
  await shows(page, "Headline numbers");
});

test("doc_ask_about_this_attaches_the_document_to_a_new_chat", async () => {
  const id = mock.addDoc({ name: "Plan.md", kind: "markdown", versions: [MD[0]] });
  await signIn("ann-token", `/vault/${id}`);
  await button("Ask about this").click();
  await until(() => !/\/vault\//.test(page.url()), "the Ask screen");
  assert.match(await composer().inputValue(), /Plan\.md/);
  await shows(page, "Plan.md");
  await composer().fill("Summarise this document.");
  mock.releaseAsk();
  await page.keyboard.press("Enter");
  await until(() => requests("POST", /\/ask$/).length === 1, "the ask");
  assert.deepEqual(mock.state.threads.at(-1).files, [id], "the document is attached to the thread");
});

test("doc_ask_for_a_change_offers_the_answer_as_the_next_version", async () => {
  const id = mock.addDoc({ name: "Prices.csv", kind: "table", versions: ["sku,name,price\nA1,Widget,10\nB2,Gadget,20\n"] });
  await signIn("ann-token", `/vault/${id}`);
  await field(page, "Row 1, name").waitFor({ state: "visible" });
  await button("Ask for a change").click();
  await field(page, "What should change?").fill("add an owner column");
  await button("Send to the assistant").click();
  await until(() => !/\/vault\//.test(page.url()), "the Ask screen");
  await until(async () => (await composer().inputValue()).startsWith("Change the document"), "the instruction in the composer");
  mock.releaseAsk();
  await composer().press("Enter");
  await shows(page, "can become the next version of the document");
  await button("Save as the next version").click();
  await until(() => saves().length === 1, "the save");
  assert.equal(saves()[0].body.base_version, 1);
  assert.ok(saves()[0].body.text.startsWith("SKU,Name,Price,Owner"), saves()[0].body.text);
  await page.getByRole("button", { name: "Open Prices.csv" }).first().waitFor({ state: "visible" });
});

// --- Phones -----------------------------------------------------------------------------------------------------

/** Every new surface at every phone width, with the measure forced narrow (the condition of spec 0203 item 1). */
test("docs_no_text_leaves_its_box_on_any_new_surface_at_any_phone_width", async () => {
  const bad = [];
  for (const width of [320, 375, 393, 430]) {
    mock.reset();
    const { c, pg } = await phone(width);
    const check = async (name) => {
      await pg.waitForTimeout(500);
      try {
        await assertNoOverflow(pg, `${width} wide, ${name}`);
      } catch (e) {
        bad.push(String(e.message).split("\n").slice(0, 8).join(" | "));
      }
    };
    const md = mock.addDoc({ name: "A rather long document name for a phone.md", kind: "markdown", versions: MD, notes: ["First", "Added a point", "A long note about what changed in this version of the document"] });
    const tbl = mock.addDoc({ name: "Prices.csv", kind: "table", versions: ["sku,name,price\nA1,Widget,10\nB2,Gadget,20\n", "sku,name,price\nA1,Widget XL,12\nB2,Gadget,20\n"] });
    const chart = mock.addDoc({ name: "Revenue.chart.json", kind: "chart", versions: [JSON.stringify((await import("./mock-api.mjs")).BLOCKS.line), JSON.stringify({ ...(await import("./mock-api.mjs")).BLOCKS.line, title: "Orders per month, changed" })] });
    await signIn("ann-token", "/", pg);
    for (const [q, wait, label] of [[Q.table, "Close module comparison", "table block"], [Q.chart, "Ledgerline 2025", "bar chart"], [Q.line, "Orders per month", "line chart"], [Q.pie, "Revenue by segment", "pie chart"], [Q.figures, "Headline numbers", "figures"], [Q.steps, "Vendor onboarding", "steps"], [Q.partial, "Here is the comparison", "block being written"]]) {
      mock.releaseAsk();
      await composer(pg).fill(q);
      await pg.keyboard.press("Enter");
      await pg.getByText(wait, { exact: false }).first().waitFor({ state: "visible" });
      await check(label);
    }
    await pg.getByRole("tab", { name: "Table", exact: true }).first().click().catch(() => undefined);
    await check("chart as a table");
    await button("Answer menu", pg).last().click();
    await menuItem(pg, "Save to the Vault").click();
    await field(pg, "Name").waitFor({ state: "visible" });
    await check("save sheet");
    await button("Cancel saving", pg).click();
    for (const [id, label] of [[md, "markdown document"], [tbl, "table document"], [chart, "chart document"]]) {
      await signIn("ann-token", `/vault/${id}`, pg);
      await pg.getByText("Version", { exact: false }).first().waitFor({ state: "visible" });
      await check(label);
      await button("Show the versions", pg).click();
      await pg.getByText("Open", { exact: false }).first().waitFor({ state: "visible" });
      await check(`${label}, versions`);
      await button("Compare version 1 with the current one", pg).click();
      await pg.waitForTimeout(400);
      await check(`${label}, compared`);
    }
    await signIn("ann-token", `/vault/${md}`, pg);
    const ed = pg.locator('textarea[aria-label="Document text"]').first();
    await ed.waitFor({ state: "attached" });
    await ed.fill("# Plan\n\nMine.");
    mock.saveElsewhere(md, "# Plan\n\nTheirs.");
    await button("Save version", pg).click();
    await pg.getByText("meanwhile", { exact: false }).first().waitFor({ state: "visible" });
    await check("conflict");
    await button("See their version", pg).click();
    await pg.getByText("Their version", { exact: false }).first().waitFor({ state: "visible" });
    await check("conflict, their version");
    await signIn("ann-token", "/vault", pg);
    await button("New document", pg).click();
    await field(pg, "Name").waitFor({ state: "visible" });
    await check("new document sheet");
    await c.close();
  }
  assert.deepEqual(bad, [], `text leaves its box:\n${bad.join("\n")}`);
});

test("docs_phone_screenshots_of_the_document_view_and_a_table_block", async () => {
  const md = mock.addDoc({ name: "Plan.md", kind: "markdown", versions: MD, notes: ["First", "Added a point", null] });
  const { c, pg } = await phone(393, 852);
  try {
    await signIn("ann-token", `/vault/${md}`, pg);
    await pg.getByText("Version 3", { exact: false }).first().waitFor({ state: "visible" });
    await pg.waitForTimeout(600);
    await shot(pg, "doc-view-phone.png");
    await button("Show the versions", pg).click();
    await pg.getByText("Added a point", { exact: false }).first().waitFor({ state: "visible" });
    await pg.getByText("Added a point", { exact: false }).first().scrollIntoViewIfNeeded();
    await pg.waitForTimeout(400);
    await shot(pg, "doc-versions-phone.png");
    await signIn("ann-token", "/", pg);
    mock.releaseAsk();
    await composer(pg).fill(Q.table);
    await pg.keyboard.press("Enter");
    await pg.getByText("Close module comparison", { exact: false }).first().waitFor({ state: "visible" });
    await pg.waitForTimeout(500);
    await blockShot(pg, "table", "block-table-phone.png");
    // The table scrolls sideways inside its card, the first column held.
    const sc = pg.locator('[aria-label="More columns, scrolls sideways"]').first();
    assert.ok(await sc.evaluate((e) => e.scrollWidth > e.clientWidth), "the table scrolls sideways on a phone");
    const before = await pg.getByText("Northbeam", { exact: true }).first().boundingBox();
    await sc.evaluate((e) => { e.scrollLeft = 200; });
    await pg.waitForTimeout(300);
    const after = await pg.getByText("Northbeam", { exact: true }).first().boundingBox();
    assert.equal(Math.round(before.x), Math.round(after.x), "the first column stays");
  } finally {
    await c.close();
  }
});

test("docs_colours_are_told_apart_without_colour_alone_and_hold_in_both_themes", async () => {
  for (const scheme of ["light", "dark"]) {
    const c = await browser.newContext({ viewport: { width: 1000, height: 900 }, deviceScaleFactor: 2, colorScheme: scheme });
    const pg = await c.newPage();
    pg.setDefaultTimeout(LONG);
    try {
      await signIn("ann-token", "/", pg);
      mock.releaseAsk();
      await composer(pg).fill(Q.line);
      await pg.keyboard.press("Enter");
      await pg.getByText("Orders per month", { exact: false }).first().waitFor({ state: "visible" });
      await pg.waitForTimeout(500);
      // The legend gives each series a marker shape as well as a colour.
      const t = await body(pg);
      assert.ok(/[●■◆▲○□]/.test(t), "markers in the legend");
      await blockShot(pg, "chart", `block-chart-line-${scheme}.png`);
    } finally {
      await c.close();
    }
  }
});

test("doc_the_editors_own_form_of_a_text_is_not_an_unsaved_change", async () => {
  // The Markdown editor writes `[1]` back as `\[1\]` and drops the last line break: opening is not editing.
  const id = mock.addDoc({ name: "Answer.md", kind: "markdown", versions: ["Acme renews every January. [1]\n"] });
  await signIn("ann-token", `/vault/${id}`);
  await shows(page, "Version 1");
  await page.locator('textarea[aria-label="Document text"]').first().waitFor({ state: "attached" });
  await page.waitForTimeout(800);
  assert.ok(!(await body()).includes("Unsaved changes"), "opening marked the document as changed");
  assert.equal(saves().length, 0);
});
