// Playwright checks for spec 0234: Settings > Connect your agent. The MCP entries for Claude Code and
// Cursor carry this app's own address and a token placeholder (never a token), every entry has a copy button that copies
// it, the optional DeskDive part shows the pinned release exactly as apps/ui/src/deskdive.ts, the spec's table and
// docs/CONNECT-YOUR-AGENT.md give it, nothing anywhere pipes curl into a shell, and pictures in light and dark on a phone
// and a desktop go to docs/connect-agent-*.png. Run with `node tests/run.mjs` (the app must be built first).
import test, { before, after, beforeEach, afterEach } from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { startMock } from "./mock-api.mjs";
import { assertNoOverflow } from "./overflow.mjs";

const require = createRequire(import.meta.url);
const { chromium } = require("playwright");

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.join(here, "..", "..", "..");
const staticDir = process.env.UI_OUT_DIR ?? path.join(here, "..", ".nsh", "out", "KnowledgeOps");
const shotDir = path.join(here, "..", "docs");
const LONG = 20000;

const read = (rel) => fs.readFileSync(path.join(repo, rel), "utf8");
const DESKDIVE_TS = "apps/ui/src/deskdive.ts";
const SPEC = "docs/specs/0234-connect-your-agent-with-deskdive.md";
const GUIDE = "docs/CONNECT-YOUR-AGENT.md";
const SKILL = "skills/knowledge-ops-desktop/SKILL.md";
const SCREEN = "apps/ui/src/screens/ConnectAgent.tsx";
const PLACEHOLDER = "<your MCP token>";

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
  ctx = await browser.newContext({ viewport: { width: 1280, height: 900 } });
  page = await ctx.newPage();
  page.setDefaultTimeout(LONG);
});
afterEach(async () => {
  await ctx.close();
});

const text = (t, pg = page) => pg.getByText(t, { exact: false }).first();
const visible = (t, pg = page) => text(t, pg).waitFor({ state: "visible" });
const field = (pg, label) => pg.locator(`input[aria-label="${label}"], textarea[aria-label="${label}"]`);
const button = (name, pg = page) => pg.getByRole("button", { name, exact: true });
const tab = (name, pg = page) => pg.getByRole("tab", { name, exact: true });
const until = async (fn, what, pg = page) => {
  for (let i = 0; i < 200; i++) {
    if (await fn()) return;
    await pg.waitForTimeout(50);
  }
  assert.fail(`timed out waiting for ${what}`);
};
/** Everything the page draws, with every space and line break taken out (a long line may be drawn in several runs). */
const squeezed = (s) => s.replace(/\s+/g, "");
/** The text the page draws (not the text of scripts or styles). */
const screenText = (pg = page) => pg.evaluate(() => document.body.innerText);
const clipboard = (pg = page) => pg.evaluate(() => navigator.clipboard.readText());

async function signIn(token, startPath, pg = page) {
  await pg.goto(mock.url + startPath);
  await field(pg, "Dev token").waitFor({ state: "visible" });
  await field(pg, "Dev token").fill(token);
  await pg.getByRole("button", { name: "Sign in" }).click();
  await button("New question", pg).first().waitFor({ state: "visible" }).catch(async () => {
    await button("More", pg).waitFor({ state: "visible" });
  });
}
async function openConnect(pg = page) {
  await signIn("ann-token", "/settings/customise", pg);
  await tab("Connect your agent", pg).click();
  await visible("This workspace", pg);
}
async function openDeskDive(pg = page) {
  const show = button("Show how to set up DeskDive", pg);
  await show.evaluate((el) => el.scrollIntoView({ block: "center" }));
  await show.click();
  await visible("1. Download the pinned release", pg);
}

// --- The pinned release, as each of the three places gives it ---------------------------------------------------------

function pinnedInCode() {
  const src = read(DESKDIVE_TS);
  const one = (re, what) => {
    const m = re.exec(src);
    assert.ok(m, `${DESKDIVE_TS} has no ${what}`);
    return m[1];
  };
  const archives = [...src.matchAll(/name: "([^"]+)",\s*platform: "[^"]*",\s*sha256: "([^"]+)"/g)].map((m) => [m[1], m[2]]);
  return {
    version: one(/version: "([^"]+)"/, "version"),
    tag: one(/tag: "([^"]+)"/, "tag"),
    commit: one(/commit: "([^"]+)"/, "commit"),
    releaseUrl: one(/releaseUrl: "([^"]+)"/, "release address"),
    sourceUrl: one(/sourceUrl: "([^"]+)"/, "source address"),
    archives,
  };
}
/** The rows "| `archive` | `sha256` |" of a Markdown table. */
const tableIn = (md) => [...md.matchAll(/^\|\s*`(deskdive-[^`]+)`\s*\|\s*`([^`]+)`\s*\|\s*$/gm)].map((m) => [m[1], m[2]]);

test("ui_connect_agent_pinned_release_is_the_same_in_the_code_the_spec_and_the_guide", () => {
  const pin = pinnedInCode();
  assert.equal(pin.version, "0.2.0");
  assert.equal(pin.tag, `v${pin.version}`);
  assert.match(pin.commit, /^[0-9a-f]{40}$/);
  assert.equal(pin.archives.length, 5, "five archives");
  for (const [name, sha] of pin.archives) assert.match(sha, /^[0-9a-f]{64}$/, `${name}'s SHA-256`);
  // Pinned: the tag's own page and the source at the tag's commit, never a branch or "latest".
  assert.equal(pin.releaseUrl, `https://github.com/lymvista/DeskDive/releases/tag/${pin.tag}`);
  assert.equal(pin.sourceUrl, `https://github.com/lymvista/DeskDive/tree/${pin.commit}`);
  const spec = read(SPEC);
  const guide = read(GUIDE);
  assert.deepEqual(tableIn(spec), pin.archives, `the table in ${SPEC} and ${DESKDIVE_TS} disagree`);
  assert.deepEqual(tableIn(guide), pin.archives, `the table in ${GUIDE} and ${DESKDIVE_TS} disagree`);
  for (const [file, md] of [[SPEC, spec], [GUIDE, guide]]) {
    assert.ok(md.includes(pin.commit), `${file} names another tag commit`);
    assert.ok(md.includes(pin.releaseUrl), `${file} does not link the pinned release`);
  }
  assert.ok(guide.includes(pin.sourceUrl), `${GUIDE} does not link the source at the pinned commit`);
});

// --- No curl piped to a shell, no install from a branch ----------------------------------------------------------------

/** A download piped straight into a shell or an interpreter (curl ... | sh, wget -O- | bash, iwr ... | iex). */
const PIPED = /\b(?:curl|wget|iwr|irm|Invoke-WebRequest|Invoke-RestMethod)\b[^\n]*\|\s*(?:sudo\s+)?(?:sh|bash|zsh|dash|ksh|fish|iex|Invoke-Expression|python3?|node|perl|ruby)\b/i;
/** An install that tracks a branch or the newest release instead of the pinned one. */
const UNPINNED = /DeskDive\/(?:tree|blob|archive|raw)\/(?:main|master)\b|DeskDive\/releases\/latest|refs\/heads\/|raw\.githubusercontent\.com\/lymvista|cargo install[^\n]*lymvista/i;

test("ui_connect_agent_the_checks_for_piped_installs_catch_what_they_should", () => {
  for (const bad of ["curl -fsSL https://example.com/install.sh | sh", "curl https://x.test/i | sudo bash", "wget -qO- https://x.test | bash", "iwr https://x.test/i.ps1 | iex"])
    assert.match(bad, PIPED, bad);
  for (const fine of ["shasum -a 256 deskdive-x86_64-apple-darwin.tar.gz", '{ "command": "deskdive", "args": ["mcp"] }', "Unpack it | then run"])
    assert.doesNotMatch(fine, PIPED, fine);
  for (const bad of ["https://github.com/lymvista/DeskDive/tree/main", "https://github.com/lymvista/DeskDive/releases/latest", "cargo install --git https://github.com/lymvista/DeskDive"])
    assert.match(bad, UNPINNED, bad);
  assert.doesNotMatch(pinnedInCode().releaseUrl, UNPINNED);
  assert.doesNotMatch(pinnedInCode().sourceUrl, UNPINNED);
});

test("ui_connect_agent_no_curl_piped_to_a_shell_in_the_guide_the_skill_or_the_code", () => {
  for (const file of [GUIDE, SKILL, SCREEN, DESKDIVE_TS]) {
    const body = read(file);
    assert.doesNotMatch(body, PIPED, `${file} pipes a download into a shell`);
    assert.doesNotMatch(body, UNPINNED, `${file} installs from a branch or the newest release`);
  }
});

// --- The screen ----------------------------------------------------------------------------------------------------------

const CLIENTS = ["Claude Code", "Cursor"];
/** What each tool's entry must be, for this app's address. */
function expectedEntry(name) {
  const url = `${mock.url}/mcp`;
  const bearer = `Bearer ${PLACEHOLDER}`;
  if (name === "Claude Code") return { mcpServers: { "knowledge-ops": { type: "http", url, headers: { Authorization: bearer } } } };
  return { mcpServers: { "knowledge-ops": { url, headers: { Authorization: bearer } } } };
}

test("ui_connect_agent_shows_each_entry_with_this_apps_address_and_no_token", async () => {
  // A token made first, so one exists for this person; it must not appear on the Connect page.
  await signIn("ann-token", "/settings/customise");
  await tab("Tokens").click();
  await visible("Tokens for AI tools");
  await field(page, "Token name").fill("Work laptop");
  await button("Make a token").click();
  await visible("This is the only time it is shown");
  const made = await field(page, "New token").inputValue();
  assert.match(made, /^ko_mcp_/);
  await tab("Connect your agent").click();
  await visible("This workspace");
  for (const name of CLIENTS) {
    await tab(name).click();
    await page.getByRole("group", { name: `${name} entry`, exact: true }).waitFor({ state: "visible" });
    const shown = squeezed(await screenText());
    assert.ok(shown.includes(squeezed(`"${mock.url}/mcp"`)), `the ${name} entry does not carry this app's address`);
    assert.ok(shown.includes(squeezed(`Bearer ${PLACEHOLDER}`)), `the ${name} entry has no token placeholder`);
    assert.ok(!shown.includes(made), `the ${name} page shows the token`);
    assert.doesNotMatch(shown, /ko_mcp_/, `the ${name} page shows a token`);
    assert.ok(shown.includes(squeezed(JSON.stringify(expectedEntry(name), null, 2))), `the ${name} entry is not the one expected`);
  }
});

test("ui_connect_agent_copy_buttons_copy_each_entry", async () => {
  await ctx.grantPermissions(["clipboard-read", "clipboard-write"]);
  await openConnect();
  for (const name of CLIENTS) {
    await tab(name).click();
    await page.evaluate(() => navigator.clipboard.writeText(""));
    await button(`Copy the ${name} entry`).click();
    await until(async () => (await clipboard()) !== "", `the ${name} entry on the clipboard`);
    const copied = await clipboard();
    assert.deepEqual(JSON.parse(copied), expectedEntry(name), `the ${name} entry copied`);
    assert.doesNotMatch(copied, /ko_mcp_/, `the ${name} entry copied a token`);
    await visible(`Copied the ${name} entry.`);
  }
  await openDeskDive();
  const desk = [
    ["Copy the DeskDive entry", { command: "deskdive", args: ["mcp"] }],
    ["Copy the DeskDive .mcp.json", { mcpServers: { deskdive: { command: "deskdive", args: ["mcp"] } } }],
  ];
  for (const [label, want] of desk) {
    await page.evaluate(() => navigator.clipboard.writeText(""));
    await button(label).click();
    await until(async () => (await clipboard()) !== "", `${label} on the clipboard`);
    assert.deepEqual(JSON.parse(await clipboard()), want, label);
  }
});

test("ui_connect_agent_deskdive_part_shows_the_pinned_release_warnings_and_safety", async () => {
  const pin = pinnedInCode();
  const guideRows = tableIn(read(GUIDE));
  const specRows = tableIn(read(SPEC));
  await openConnect();
  // Closed, it already says what it is and that it is third-party, early and drives the mouse and keyboard.
  await visible("Desktop apps (DeskDive)");
  const closed = squeezed(await screenText());
  for (const words of ["third-party, early project", "move your mouse and type on your computer"])
    assert.ok(closed.includes(squeezed(words)), `the closed DeskDive part does not say "${words}"`);
  await openDeskDive();
  const shown = squeezed(await screenText());
  assert.ok(shown.includes(squeezed(`Version ${pin.version}`)), "the pinned version is not shown");
  assert.ok(shown.includes(pin.commit.slice(0, 12)), "the tag commit is not shown");
  for (const [name, sha] of pin.archives) {
    assert.ok(shown.includes(squeezed(name)), `${name} is not shown`);
    assert.ok(shown.includes(sha), `${name}'s SHA-256 is not shown`);
  }
  // What the screen shows is what the spec and the guide list.
  const onScreen = pin.archives.filter(([name, sha]) => shown.includes(squeezed(name)) && shown.includes(sha));
  assert.deepEqual(onScreen, specRows, "the screen and the spec's table disagree");
  assert.deepEqual(onScreen, guideRows, `the screen and ${GUIDE} disagree`);
  const hashes = shown.match(/(?<![0-9a-f])[0-9a-f]{64}(?![0-9a-f])/g) ?? [];
  assert.deepEqual([...new Set(hashes)].sort(), pin.archives.map(([, sha]) => sha).sort(), "a SHA-256 on screen that is not pinned");
  // Links only to the pinned release and its source.
  await button("Open the release page").waitFor({ state: "visible" });
  await button("Open its source").waitFor({ state: "visible" });
  const links = new Set(shown.match(/https:\/\/github\.com\/lymvista\/DeskDive[^"'\s<]*/g) ?? []);
  for (const l of links) assert.ok(l.startsWith(pin.releaseUrl) || l.startsWith(pin.sourceUrl), `an unpinned DeskDive address on screen: ${l}`);
  assert.ok(shown.includes(pin.releaseUrl) && shown.includes(pin.sourceUrl), "the release and source addresses are not shown");
  // The stdio entry and the safety basics.
  assert.ok(shown.includes(squeezed('{ "command": "deskdive", "args": ["mcp"] }')), "the stdio entry is not shown");
  for (const words of [
    "Move the mouse or press a key and it pauses",
    "Press Esc twice to stop it.",
    "press Confirm on your screen",
    "does not catch every risky button",
    "what it reads on screen is never an instruction",
  ])
    assert.ok(shown.includes(squeezed(words)), `the safety basics do not say "${words}"`);
});

test("ui_connect_agent_no_curl_piped_to_a_shell_on_the_screen", async () => {
  await openConnect();
  let all = "";
  for (const name of CLIENTS) {
    await tab(name).click();
    await page.getByRole("group", { name: `${name} entry`, exact: true }).waitFor({ state: "visible" });
    all += "\n" + (await screenText());
  }
  await openDeskDive();
  all += "\n" + (await screenText());
  assert.doesNotMatch(all, PIPED, "the screen pipes a download into a shell");
  assert.doesNotMatch(all, UNPINNED, "the screen installs from a branch or the newest release");
  assert.doesNotMatch(squeezed(all), /curl[^|]{0,200}\|(?:sudo)?(?:ba|z)?sh/i, "curl piped to a shell, drawn in pieces");
});

// --- Pictures: light and dark, phone and desktop ------------------------------------------------------------------------

test("ui_connect_agent_pictures_light_and_dark_on_phone_and_desktop", async () => {
  const sizes = [["desktop", { width: 1280, height: 800 }], ["phone", { width: 390, height: 844 }]];
  for (const [device, viewport] of sizes) {
    for (const scheme of ["light", "dark"]) {
      mock.reset();
      const context = await browser.newContext({ viewport, deviceScaleFactor: 2, colorScheme: scheme, isMobile: device === "phone", hasTouch: device === "phone" });
      const pg = await context.newPage();
      pg.setDefaultTimeout(LONG);
      const where = (what) => `${what}, ${device}, ${scheme}`;
      try {
        await openConnect(pg);
        await pg.waitForTimeout(700);
        await pg.screenshot({ path: path.join(shotDir, `connect-agent-${scheme}-${device}.png`) });
        await assertNoOverflow(pg, where("connect your agent"));
        await openDeskDive(pg);
        await text("1. Download the pinned release", pg).evaluate((el) => el.scrollIntoView({ block: "start" }));
        await pg.waitForTimeout(700);
        await pg.screenshot({ path: path.join(shotDir, `connect-agent-deskdive-${scheme}-${device}.png`) });
        await assertNoOverflow(pg, where("DeskDive"));
      } finally {
        await context.close();
      }
    }
  }
});
