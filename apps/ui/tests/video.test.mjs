// Video in the vault (spec 0214): the player with its transcript. A tap on a paragraph moves the video to its time;
// the video is fetched in byte ranges. Run with `node --test apps/ui/tests/video.test.mjs`. The first test needs
// neither a build nor a browser: the contrast of what the player draws, light and dark. The browser tests build the
// player's own page (`tests/video-harness`, since the file sheet is not wired to it yet) into a directory of their own,
// make a short WebM with ffmpeg (SKIPPED without it), and save screenshots on a phone and a desktop, light and dark,
// to `VIDEO_SHOTS` (default /mnt/project-files/knowledge-ops/ui-review-2026-12-12/video).
import test, { after } from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { startMock } from "./mock-api.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, "..");
const SHOTS = process.env.VIDEO_SHOTS ?? "/mnt/project-files/knowledge-ops/ui-review-2026-12-12/video";
const LONG = 20000;

// --- Contrast of what the player draws (no browser) ----------------------------------------------------------------

const shipped = JSON.parse(fs.readFileSync(path.join(ui, "theme.json"), "utf8")).cssVars;
const { IRON_RAIN } = await import(path.join(ui, "src", "ui", "ironRain.ts"));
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

test("video_player_colours_meet_aa_light_and_dark", () => {
  const bad = [];
  for (const mode of ["light", "dark"]) {
    const t = tokens(mode);
    const c = (k) => hex(t[k]);
    const bg = c("bg");
    // The file sheet is the strong glass over the page, or the standard glass, or its opaque tint.
    const sheets = { "glass-strong": over(c("glass-strong"), bg), glass: over(c("glass"), bg), "glass-solid": over(c("glass-solid"), bg) };
    for (const [where, sheet] of Object.entries(sheets)) {
      const hover = over(c("surface-2"), sheet);
      const current = over(c("accent-soft"), sheet);
      const checks = [
        // Text: a paragraph (text), the time of a paragraph (accent), the heading and the notes (text-2).
        ["paragraph text on the sheet", c("text"), sheet, 4.5],
        ["time (accent) on the sheet", c("accent"), sheet, 4.5],
        ["time (accent) under the pointer", c("accent"), hover, 4.5],
        ["paragraph text under the pointer", c("text"), hover, 4.5],
        ["text-2 (heading, notes) on the sheet", c("text-2"), sheet, 4.5],
        // The paragraph being said: its time and text in `text` on the accent tint.
        ["text on the current paragraph", c("text"), current, 4.5],
        ["error text on the sheet", c("danger"), sheet, 4.5],
        // Edges and marks: the focus ring (accent) and the alert icon (danger).
        ["focus ring on the sheet", c("accent"), sheet, 3],
        ["focus ring on the current paragraph", c("accent"), current, 3],
        ["alert icon on the sheet", c("danger"), sheet, 3],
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

const ffmpeg = spawnSync("ffmpeg", ["-version"]).status === 0;
const nshBin = [process.env.NSH, "nsh", "/var/tmp/nsh-0.8.0/src/target/release/nsh"].find(
  (b) => b && spawnSync(b, ["--version"]).status === 0,
);
const skip = !ffmpeg ? "SKIPPED: ffmpeg is not installed" : !nshBin ? "SKIPPED: nsh is not installed" : false;

const require = createRequire(import.meta.url);
let mock, browser, work, webm;
/** The built app's own mock (the tests of a cited moment, below). */
let appMock;

/** Builds the player's page into a directory of its own (the app's build output is left alone). */
function buildHarness() {
  const dir = path.join(here, "video-harness");
  const app = JSON.parse(fs.readFileSync(path.join(ui, "nsh.json"), "utf8"));
  const { web, ...rest } = app;
  fs.writeFileSync(
    path.join(dir, "nsh.json"),
    JSON.stringify({ ...rest, name: "VideoHarness", id: "dev.knowledgeops.videoharness", web: { base: "/" }, theme: "../../theme.json" }, null, 2),
  );
  const out = path.join(work, "out");
  const r = spawnSync(nshBin, ["package", "App.tsx", "--target", "web", "-o", out], { cwd: dir, encoding: "utf8" });
  assert.equal(r.status, 0, `the harness did not build:\n${r.stdout}\n${r.stderr}`);
  const index = fs.readdirSync(out, { recursive: true }).find((p) => String(p).endsWith("index.html"));
  assert.ok(index, "the build has an index.html");
  return path.dirname(path.join(out, String(index)));
}

/** A 12-second test card with a tone, as VP8 and Vorbis: what the test's Chromium plays. */
function makeWebm() {
  const file = path.join(work, "standup.webm");
  const r = spawnSync("ffmpeg", ["-hide_banner", "-loglevel", "error", "-nostdin", "-y",
    "-f", "lavfi", "-i", "testsrc=size=320x180:rate=15:duration=12", "-f", "lavfi", "-i", "sine=frequency=440:duration=12",
    "-c:v", "libvpx", "-b:v", "200k", "-c:a", "libvorbis", "-shortest", file]);
  assert.equal(r.status, 0, String(r.stderr));
  return fs.readFileSync(file);
}

const TRANSCRIPT = [
  "[0:00] Good morning, everyone. Let's start with the release.",
  "[0:04] The pricing page ships on Thursday; legal signed off on the terms yesterday.",
  "[0:08] Support needs the new help article before then.",
].join("\n\n");

async function ready() {
  if (mock) return;
  work = fs.mkdtempSync(path.join(os.tmpdir(), "ko-video-ui-"));
  webm = makeWebm();
  const staticDir = buildHarness();
  mock = await startMock({ staticDir });
  // A Chromium of the machine's own (`PLAYWRIGHT_CHROMIUM`, as `EDGE_CHROMIUM` in edge.test.mjs), else Playwright's.
  const own = process.env.PLAYWRIGHT_CHROMIUM ?? process.env.EDGE_CHROMIUM;
  browser = await chromium().launch(own ? { executablePath: own } : {});
}
const chromium = () => require("playwright").chromium;
const devices = () => require("playwright").devices;

after(async () => {
  await browser?.close();
  await mock?.close();
  await appMock?.close();
  if (work) fs.rmSync(work, { recursive: true, force: true });
});

/** The mock as it starts each test: a signed-in cookie session (Ann) and the video in the company's vault. */
function seed() {
  mock.reset();
  mock.state.auth.session = true;
  mock.state.auth.person = "ann-token";
  const id = mock.addFile({ id: "f-video", name: "Weekly standup.webm", mime: "video/webm", text: TRANSCRIPT, placement: "company" });
  const f = mock.state.files.find((x) => x.id === id);
  f.bytes = webm;
  f.size = webm.length;
}

async function open(kind, scheme) {
  const ctx = await browser.newContext(
    kind === "phone" ? { ...devices()["iPhone 13"], colorScheme: scheme } : { viewport: { width: 1280, height: 800 }, deviceScaleFactor: 2, colorScheme: scheme },
  );
  await ctx.addCookies([{ name: "ko_session", value: "mock-session", url: mock.url }]);
  const page = await ctx.newPage();
  page.setDefaultTimeout(LONG);
  await page.goto(mock.url + "/");
  await page.getByRole("button", { name: /^Play from 8 seconds/ }).waitFor({ state: "visible" });
  return { ctx, page };
}

const row = (page, seconds) => page.getByRole("button", { name: new RegExp(`^Play from ${seconds}: `) });
const currentTime = (page) => page.evaluate(() => document.querySelector("video")?.currentTime ?? -1);

test("tapping_a_paragraph_seeks_the_video_to_its_time", { skip }, async () => {
  await ready();
  seed();
  const { ctx, page } = await open("desktop", "light");
  try {
    // Three paragraphs with their times, the first marked as the one being said.
    for (const t of ["0:00", "0:04", "0:08"]) await page.getByText(t, { exact: true }).waitFor({ state: "visible" });
    await page.waitForFunction(() => (document.querySelector("video")?.readyState ?? 0) >= 1);
    assert.equal(await row(page, "0 seconds").getAttribute("aria-selected"), "true");

    await row(page, "8 seconds").click();
    await page.waitForFunction(() => Math.abs((document.querySelector("video")?.currentTime ?? -1) - 8) < 0.5);
    assert.equal(await row(page, "8 seconds").getAttribute("aria-selected"), "true");
    assert.notEqual(await row(page, "0 seconds").getAttribute("aria-selected"), "true");

    await row(page, "4 seconds").focus();
    await page.keyboard.press("Enter");
    await page.waitForFunction(() => Math.abs((document.querySelector("video")?.currentTime ?? -1) - 4) < 0.5);
    assert.ok(Math.abs((await currentTime(page)) - 4) < 0.5);

    // The video came from the file's own address, which answers ranges: the browser asked for them.
    const asked = mock.state.ranges ?? [];
    assert.ok(asked.some((r) => typeof r === "string" && r.startsWith("bytes=")), `ranges asked: ${JSON.stringify(asked)}`);
    assert.ok(mock.log.some((r) => r.method === "GET" && r.path === "/v1/files/f-video/content" && r.cookie));
    assert.ok(!mock.log.some((r) => r.path.includes("download-link")), "a cookie session needs no one-time link");
  } finally {
    await ctx.close();
  }
});

test("a_video_still_being_read_says_so", { skip }, async () => {
  await ready();
  seed();
  const f = mock.state.files.find((x) => x.id === "f-video");
  f.text = null;
  f.extraction = { state: "failed", why: "the video is longer than the 4 hour limit" };
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 } });
  await ctx.addCookies([{ name: "ko_session", value: "mock-session", url: mock.url }]);
  const page = await ctx.newPage();
  page.setDefaultTimeout(LONG);
  try {
    await page.goto(mock.url + "/");
    await page.getByText("The transcript could not be made: the video is longer than the 4 hour limit").waitFor({ state: "visible" });
    assert.equal(await page.getByRole("button", { name: /^Play from/ }).count(), 0);
  } finally {
    await ctx.close();
  }
});

test("video_player_screenshots_phone_and_desktop_light_and_dark", { skip }, async () => {
  await ready();
  fs.mkdirSync(SHOTS, { recursive: true });
  for (const kind of ["phone", "desktop"]) {
    for (const scheme of ["light", "dark"]) {
      seed();
      const { ctx, page } = await open(kind, scheme);
      try {
        await page.waitForFunction(() => (document.querySelector("video")?.readyState ?? 0) >= 2);
        await row(page, "4 seconds").click();
        await page.waitForFunction(() => Math.abs((document.querySelector("video")?.currentTime ?? -1) - 4) < 0.5);
        // Nothing runs past the edge of the screen.
        const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
        assert.ok(overflow <= 1, `${kind} ${scheme}: ${overflow}px wider than the screen`);
        // Every transcript row is at least 44 points tall on a phone (touch target).
        if (kind === "phone") {
          const heights = await page.getByRole("button", { name: /^Play from/ }).evaluateAll((els) => els.map((e) => e.getBoundingClientRect().height));
          assert.ok(heights.every((h) => h >= 44), `rows: ${heights}`);
        }
        await page.screenshot({ path: path.join(SHOTS, `${kind}-${scheme}.png`), fullPage: true });
      } finally {
        await ctx.close();
      }
    }
  }
});

// --- A cited moment of a video opens the player there (spec 0214) --------------------------------------------------

test("the_time_at_the_start_of_a_source_is_read_as_m_ss_or_h_mm_ss", async () => {
  const { parseMarker, citedMoment } = await import(path.join(ui, "src", "state", "videoTime.ts"));
  assert.equal(parseMarker("[12:40] We agreed the budget.")?.ms, 760_000);
  assert.equal(parseMarker("[12:40] We agreed the budget.")?.rest, "We agreed the budget.");
  assert.equal(parseMarker("[0:08] Support")?.ms, 8_000);
  assert.equal(parseMarker("[1:02:03] Later on")?.ms, 3_723_000);
  assert.equal(parseMarker("[10:00:00] Very late")?.ms, 36_000_000);
  // Not a time at the start: nothing.
  for (const bad of ["", "12:40 no brackets", "[12:60] sixty seconds", "[1:60:00] sixty minutes", "[1:2] one digit",
    "[a:bc] letters", "Said at [12:40] in the middle", "[12:40", "[-1:00] negative", "[1:00:00:00] too many"]) {
    assert.equal(parseMarker(bad), null, `"${bad}" has no time`);
  }
  // A cited source: the file and the moment, only for a video, and only when the text starts with a time.
  assert.deepEqual(citedMoment({ file: "f-1", mime: "video/webm", text: "[1:02:03] x" }), { file: "f-1", ms: 3_723_000, checkFile: false });
  assert.deepEqual(citedMoment({ file: "f-1", mime: null, text: "[0:04] x" }), { file: "f-1", ms: 4_000, checkFile: true });
  assert.equal(citedMoment({ file: "f-1", mime: "application/pdf", text: "[0:04] x" }), null);
  assert.equal(citedMoment({ file: "f-1", mime: "video/mp4", text: "No time here" }), null);
  assert.equal(citedMoment({ file: null, mime: "video/mp4", text: "[0:04] x" }), null);
  assert.equal(citedMoment({ mime: "video/mp4" }), null);
});

const appDir = process.env.UI_OUT_DIR ?? path.join(ui, ".nsh", "out", "KnowledgeOps");

/** The built app (not the harness) against a mock of its own, with the video and an answer that cites it. */
async function readyApp() {
  await ready();
  assert.ok(fs.existsSync(appDir), `the app is built at ${appDir}`);
  appMock ??= await startMock({ staticDir: appDir });
  appMock.reset();
  // Signed in with the cookie session, as people are (the app looks for it when the server offers single sign-on).
  appMock.state.auth.oidc = true;
  appMock.state.auth.session = true;
  appMock.state.auth.person = "ann-token";
  appMock.addFile({ id: "f-video", name: "Weekly standup.webm", mime: "video/webm", text: TRANSCRIPT, placement: "company" });
  const f = appMock.state.files.find((x) => x.id === "f-video");
  f.bytes = webm;
  f.size = webm.length;
  appMock.addFile({ id: "f-notes", name: "Release notes.md", text: "[0:03] Not a video, though it starts with a time.", placement: "company" });
  appMock.addThread({
    id: "t-video",
    title: "Help article timing",
    turns: [{
      question: "When does support need the help article?",
      answer: {
        text: "Support needs the new help article before the pricing page ships [1], and the page ships on Thursday [2].",
        citations: [
          { index: 1, claim: "claim-v1", statement: "Support needs the new help article before the pricing page ships.", probability: 0.9, kind: "fact",
            sources: ["s-v1", "s-notes"],
            quotes: [
              { source: "s-v1", file: "f-video", mime: "video/webm", text: "[0:08] Support needs the new help article before then." },
              { source: "s-notes", file: "f-notes", mime: "text/markdown", text: "[0:03] Not a video, though it starts with a time." },
            ] },
          // The server did not say the file's type: the app looks the file up before it offers to play it.
          { index: 2, claim: "claim-v2", statement: "The pricing page ships on Thursday.", probability: 0.85, kind: "fact",
            sources: ["s-v2"], quotes: [{ source: "s-v2", file: "f-video", text: "[0:04] The pricing page ships on Thursday." }] },
        ],
        confidence: 0.88, open_conflicts: [], packs_used: [],
      },
    }],
  });
}

async function openApp(kind, url) {
  const ctx = await browser.newContext(
    kind === "phone" ? { ...devices()["iPhone 13"] } : { viewport: { width: 1280, height: 800 }, deviceScaleFactor: 1 },
  );
  await ctx.addCookies([{ name: "ko_session", value: "mock-session", url: appMock.url }]);
  const page = await ctx.newPage();
  page.setDefaultTimeout(LONG);
  await page.goto(appMock.url + url);
  return { ctx, page };
}

/** Waits until the video's current time is within 1.5 s of `seconds`; fails with the time it had. */
async function playerAt(page, seconds) {
  try {
    await page.waitForFunction((s) => {
      const v = document.querySelector("video");
      return v !== null && v.readyState >= 1 && Math.abs(v.currentTime - s) <= 1.5;
    }, seconds, { timeout: LONG });
  } catch (e) {
    assert.fail(`the player is at ${await currentTime(page)} s, not ${seconds} s`);
  }
}

const exactly = (page, name) => page.getByRole("button", { name, exact: true });

for (const kind of ["desktop", "phone"]) {
  test(`a_cited_video_source_plays_from_its_moment_${kind}`, { skip }, async () => {
    await readyApp();
    const { ctx, page } = await openApp(kind, "/t/t-video");
    try {
      await exactly(page, "Citation 1").click();
      const panel = page.getByRole("region", { name: "Evidence" });
      await panel.waitFor({ state: "visible" });
      const play8 = exactly(panel, "Play from 0:08");
      await play8.waitFor({ state: "visible" });
      // A source of a file that is not a video gets no button, even when its text starts with a time.
      assert.equal(await panel.getByRole("button", { name: "Play from 0:03" }).count(), 0);
      // The source whose type the server did not say: offered once the file is known to be a video.
      await exactly(panel, "Play from 0:04").waitFor({ state: "visible" });
      if (kind === "phone") {
        const h = (await play8.boundingBox()).height;
        assert.ok(h >= 44, `the button is ${h} points tall`);
      }

      await play8.click();
      await page.waitForURL((u) => u.pathname === "/vault/f-video");
      await panel.waitFor({ state: "hidden" });
      await playerAt(page, 8);
      // Taken once: the time is out of the address, so a reload starts from the beginning.
      await page.waitForURL((u) => !u.searchParams.has("t"));
      await page.reload();
      await page.waitForFunction(() => (document.querySelector("video")?.readyState ?? 0) >= 1);
      await page.waitForTimeout(300);
      assert.ok((await currentTime(page)) < 1, `after a reload the player is at ${await currentTime(page)} s`);

      // The second citation's source, from the conversation again.
      await page.goto(appMock.url + "/t/t-video");
      await exactly(page, "Citation 2").click();
      await exactly(page.getByRole("region", { name: "Evidence" }), "Play from 0:04").click();
      await page.waitForURL((u) => u.pathname === "/vault/f-video");
      await playerAt(page, 4);
    } finally {
      await ctx.close();
    }
  });
}

test("a_vault_address_with_a_time_opens_the_video_there", { skip }, async () => {
  await readyApp();
  const { ctx, page } = await openApp("desktop", "/vault/f-video?t=4");
  try {
    await playerAt(page, 4);
    await page.waitForURL((u) => u.pathname === "/vault/f-video" && !u.searchParams.has("t"));
    // A paragraph tapped afterwards still moves the video (the start time does not come back).
    await row(page, "8 seconds").click();
    await playerAt(page, 8);
  } finally {
    await ctx.close();
  }
});
