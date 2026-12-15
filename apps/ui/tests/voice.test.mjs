// Spec 0213: speaking into the composer and the interview answer box. Playwright on the built app with
// Chromium's fake microphone (`--use-fake-device-for-media-stream`, a tone) and the mock API's
// `POST /v1/speech/transcribe`. Run alone with
//
//     node --test apps/ui/tests/voice.test.mjs
//
// (the app must be built first, apps/ui/.nsh/out/KnowledgeOps or UI_OUT_DIR). What is checked:
//   - the mic records, the page sends 16 kHz mono 16-bit WAV, and the words go into the box at the cursor;
//     nothing is sent on the person's behalf, and the microphone is released when the recording ends;
//   - Cancel sends nothing; a refused microphone says so in one line and typing still works;
//   - the server's refusals read plainly, and a failed transcription keeps the recording for Try again;
//   - the interview answer box has the mic too, and keeps "Answer with a recording" (a file) as a fallback;
//   - contrast, read from the drawn page in light and dark: 4.5:1 for text, 3:1 for the mic's edge, its glyph,
//     the recording disc and the stop square (spec 0210's rules).
// Screenshots (phone and desktop, light and dark, idle and recording) go to VOICE_SHOTS_DIR, by default
// /mnt/project-files/knowledge-ops/ui-review-2026-12-12/voice when that folder's parent exists.
import test, { before, after, beforeEach, afterEach } from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { startMock } from "./mock-api.mjs";

const require = createRequire(import.meta.url);
const { chromium, devices } = require("playwright");

const here = path.dirname(fileURLToPath(import.meta.url));
const staticDir = process.env.UI_OUT_DIR ?? path.join(here, "..", ".nsh", "out", "KnowledgeOps");
const REVIEW = "/mnt/project-files/knowledge-ops/ui-review-2026-12-12";
const shotDir = process.env.VOICE_SHOTS_DIR ?? (fs.existsSync(REVIEW) ? path.join(REVIEW, "voice") : null);
const LONG = 20000;
const SPOKEN = "the invoices go out on the first";

let mock, browser, ctx, page;

before(async () => {
  mock = await startMock({ staticDir });
  browser = await chromium.launch({ args: ["--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream"] });
  if (shotDir) fs.mkdirSync(shotDir, { recursive: true });
});
after(async () => {
  await browser?.close();
  await mock?.close();
});
beforeEach(async () => {
  mock.reset();
  ctx = await newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 });
  page = await ctx.newPage();
});
afterEach(async () => {
  await ctx?.close();
});

/** A context whose pages keep every microphone stream they are given (to check it is released). */
async function newContext(options) {
  const c = await browser.newContext(options);
  await c.addInitScript(() => {
    window.__mics = [];
    const md = navigator.mediaDevices;
    if (!md?.getUserMedia) return;
    const get = md.getUserMedia.bind(md);
    md.getUserMedia = async (constraints) => {
      const stream = await get(constraints);
      window.__mics.push(stream);
      return stream;
    };
  });
  return c;
}

const field = (pg, label) => pg.locator(`input[aria-label="${label}"], textarea[aria-label="${label}"]`);
const button = (name, pg = page) => pg.getByRole("button", { name, exact: true });
const text = (t, pg = page) => pg.getByText(t, { exact: false }).first();
const visible = (t, pg = page) => text(t, pg).waitFor({ state: "visible", timeout: LONG });
const askPaths = () => mock.log.filter((r) => r.method === "POST" && /^\/v1\/threads\/[^/]+\/ask$/.test(r.path));
const until = async (fn, what) => {
  for (let i = 0; i < 200; i++) {
    if (await fn()) return;
    await new Promise((r) => setTimeout(r, 50));
  }
  assert.fail(`timed out waiting for ${what}`);
};
/** Whether every microphone track the page was given has ended. */
const micsReleased = (pg = page) =>
  pg.evaluate(() => window.__mics.length > 0 && window.__mics.every((s) => s.getTracks().every((t) => t.readyState === "ended")));

async function signIn(pg = page) {
  pg.setDefaultTimeout(LONG);
  await pg.goto(mock.url + "/");
  await field(pg, "Dev token").fill("ann-token");
  await pg.getByRole("button", { name: "Sign in" }).click();
  await field(pg, "Question").waitFor({ state: "visible" });
}

/** Records about `ms` of the fake microphone with a tap, then a second tap. */
async function speak(pg = page, ms = 1200) {
  await button("Speak", pg).click();
  await visible("Recording", pg);
  await pg.waitForTimeout(ms);
  await button("Stop recording", pg).click();
}

/** The RIFF header of an upload: what the page converted the recording to. */
function wavHeader(buf) {
  assert.ok(buf && buf.length > 44, "no recording arrived");
  return {
    riff: buf.toString("latin1", 0, 4),
    wave: buf.toString("latin1", 8, 12),
    format: buf.readUInt16LE(20),
    channels: buf.readUInt16LE(22),
    rate: buf.readUInt32LE(24),
    bits: buf.readUInt16LE(34),
  };
}

// ---- Colour arithmetic (WCAG 2), on the colours the page draws -------------------------------------------------

const rgba = (css) => {
  const m = /rgba?\(([^)]+)\)/.exec(css || "");
  if (!m) return null;
  const p = m[1].split(/[ ,/]+/).filter(Boolean).map(Number);
  return { r: p[0], g: p[1], b: p[2], a: p.length > 3 ? p[3] : 1 };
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

/** The colours the mic and its status row are drawn in, read from the page. */
async function drawnColours(pg) {
  // Past the 120 ms colour transitions, so the settled colours are read.
  await pg.waitForTimeout(300);
  return pg.evaluate(() => {
    const opaque = (el) => {
      for (let n = el; n; n = n.parentElement) {
        const c = getComputedStyle(n).backgroundColor;
        if (c && c !== "transparent" && !/rgba\([^)]*,\s*0\)$/.test(c)) return c;
      }
      return "rgb(255, 255, 255)";
    };
    const out = {};
    const mic = document.querySelector('[role="button"][aria-label="Speak"], [role="button"][aria-label="Stop recording"]');
    if (mic) {
      const disc = mic.firstElementChild;
      out.card = opaque(mic.parentElement);
      out.disc = getComputedStyle(disc).backgroundColor;
      const border = disc.querySelector(".nsh-border");
      out.edge = border ? getComputedStyle(border).borderTopColor : null;
      out.edgeWidth = border ? getComputedStyle(border).borderTopWidth : null;
      const square = [...disc.children].find((c) => !c.classList.contains("nsh-border") && getComputedStyle(c).backgroundColor !== "rgba(0, 0, 0, 0)");
      out.square = square ? getComputedStyle(square).backgroundColor : null;
      // The glyph: the most opaque pixel of its canvas.
      const canvas = disc.querySelector("canvas");
      if (canvas) {
        const d = canvas.getContext("2d").getImageData(0, 0, canvas.width, canvas.height).data;
        let best = null;
        for (let i = 0; i < d.length; i += 4) if (!best || d[i + 3] > best[3]) best = [d[i], d[i + 1], d[i + 2], d[i + 3]];
        out.glyph = best && `rgba(${best[0]}, ${best[1]}, ${best[2]}, ${best[3] / 255})`;
      }
    }
    const textColour = (label) => {
      const el = [...document.querySelectorAll("*")].find((n) => n.childElementCount === 0 && n.textContent.trim() === label);
      return el ? { color: getComputedStyle(el).color, behind: opaque(el) } : null;
    };
    for (const label of ["Recording", "Cancel", "Turning your words into text…", "Try again", "Dismiss"]) out[label] = textColour(label);
    const cancel = document.querySelector('[role="button"][aria-label="Cancel recording"]');
    if (cancel) {
      const b = cancel.querySelector(".nsh-border") ?? cancel;
      out.cancelEdge = getComputedStyle(b).borderTopColor;
    }
    return out;
  });
}

function assertContrast(c, where, required = []) {
  if (process.env.VOICE_PRINT_COLOURS) console.log(where, JSON.stringify(c));
  for (const label of required) assert.ok(c[label], `${where}: "${label}" not found`);
  const card = rgba(c.card);
  const check = (what, fg, bg, min) => {
    assert.ok(fg && bg, `${where}: ${what} not found`);
    const r = ratio(over(fg, bg), bg);
    assert.ok(r >= min, `${where}: ${what} ${r.toFixed(2)}:1 < ${min}:1`);
  };
  if (c.square) {
    // Recording: the filled disc on the card, the stop square on the disc.
    const disc = over(rgba(c.disc), card);
    check("the recording disc", disc, card, 3);
    check("the stop square", rgba(c.square), disc, 3);
  } else {
    check("the mic's edge", rgba(c.edge), card, 3);
    check("the mic's glyph", rgba(c.glyph), card, 3);
  }
  for (const label of ["Recording", "Cancel", "Turning your words into text…", "Try again", "Dismiss"]) {
    const t = c[label];
    if (t) check(`"${label}"`, rgba(t.color), rgba(t.behind), 4.5);
  }
  if (c.cancelEdge && c.Cancel) check("Cancel's edge", rgba(c.cancelEdge), rgba(c.Cancel.behind), 3);
}

async function shot(pg, name) {
  if (!shotDir) return;
  await pg.screenshot({ path: path.join(shotDir, `${name}.png`) });
}

// ---- The composer ------------------------------------------------------------------------------------------

test("voice_mic_records_and_fills_the_composer_at_the_cursor_without_sending", async () => {
  await signIn();
  const box = field(page, "Question");
  await box.fill("Hello world");
  // The cursor goes after "Hello".
  await box.press("End");
  for (let i = 0; i < " world".length; i++) await box.press("ArrowLeft");
  await button("Speak").click();
  await visible("Recording");
  await visible("/ 2:00");
  assert.equal(await button("Cancel recording").count(), 1);
  await page.waitForTimeout(1200);
  await button("Stop recording").click();
  await until(async () => (await box.inputValue()) === `Hello ${SPOKEN} world`, "the words in the box");

  // Nothing was sent: the person sends.
  assert.equal(askPaths().length, 0, "the transcript was sent on the person's behalf");
  const up = mock.state.voice.speech;
  assert.equal(up.length, 1);
  assert.equal(up[0].type, "audio/wav");
  assert.deepEqual(wavHeader(up[0].body), { riff: "RIFF", wave: "WAVE", format: 1, channels: 1, rate: 16000, bits: 16 });
  // About 1.2 s of 16 kHz 16-bit audio, so neither empty nor the browser's own container.
  assert.ok(up[0].bytes > 16000 && up[0].bytes < 16000 * 2 * 10, `${up[0].bytes} bytes`);
  await until(() => micsReleased(), "the microphone to be released");
  assert.equal(await button("Speak").count(), 1);

  // Sending is still the person's Enter.
  await box.press("End");
  await page.keyboard.press("Enter");
  await until(() => askPaths().length === 1, "the question to be sent");
  assert.equal(askPaths()[0].body.message, `Hello ${SPOKEN} world`);
});

test("voice_cancel_sends_nothing_and_releases_the_microphone", async () => {
  await signIn();
  const box = field(page, "Question");
  await box.fill("Keep this");
  await button("Speak").click();
  await visible("Recording");
  await page.waitForTimeout(500);
  await button("Cancel recording").click();
  await button("Speak").waitFor({ state: "visible" });
  await until(() => micsReleased(), "the microphone to be released");
  await page.waitForTimeout(300);
  assert.equal(mock.state.voice.speech.length, 0, "a cancelled recording was uploaded");
  assert.equal(await box.inputValue(), "Keep this");
});

test("voice_refused_microphone_leaves_typing_working", async () => {
  await ctx.addInitScript(() => {
    navigator.mediaDevices.getUserMedia = () => Promise.reject(new DOMException("Permission denied", "NotAllowedError"));
  });
  await signIn();
  await button("Speak").click();
  await visible("The browser didn't allow the microphone. You can keep typing.");
  assert.equal(mock.state.voice.speech.length, 0);
  const box = field(page, "Question");
  await box.fill("Typed instead");
  await page.keyboard.press("Enter");
  await until(() => askPaths().length === 1, "the typed question to be sent");
  assert.equal(askPaths()[0].body.message, "Typed instead");
});

test("voice_server_answers_read_plainly_and_a_failure_keeps_the_recording", async () => {
  await signIn();
  const box = field(page, "Question");
  // No speech-to-text on the server.
  mock.state.voice.available = false;
  await speak();
  await visible("Voice isn't set up for your workspace yet.");
  assert.equal(await button("Try again").count(), 0);
  assert.equal(await box.inputValue(), "");
  await button("Dismiss").click();

  // The provider fails once: the recording is kept, and Try again sends the same bytes.
  mock.state.voice.available = true;
  mock.state.voice.speechError = [502, "speech_unavailable", "the speech provider failed"];
  await speak();
  await visible("Couldn't turn your words into text just now.");
  await button("Try again").click();
  await until(async () => (await box.inputValue()) === SPOKEN, "the words after Try again");
  const up = mock.state.voice.speech;
  assert.equal(up.length, 3);
  assert.ok(up[1].body.equals(up[2].body), "Try again sent a different recording");
  assert.equal(askPaths().length, 0);
});

// ---- Interviews --------------------------------------------------------------------------------------------

test("voice_interview_answer_box_has_the_mic_and_keeps_the_file_fallback", async () => {
  await signIn();
  await button("Interviews").click();
  await button("Resume Supplier onboarding").click();
  await visible("Who signs off a supplier before the first order?");
  assert.equal(await button("Answer with a recording").count(), 1, "the file fallback is gone");
  const replies = () => mock.log.filter((r) => r.method === "POST" && /^\/v1\/interviews\/[^/]+\/(reply|voice)$/.test(r.path)).length;
  const before = replies();
  await speak();
  const box = field(page, "Your reply");
  await until(async () => (await box.inputValue()) === SPOKEN, "the words in the answer box");
  assert.equal(replies(), before, "the answer was sent on the person's behalf");
  assert.equal(mock.state.voice.uploads.length, 0, "the interview voice route was used");
  await shot(page, "interview-desktop-light-filled");
});

// ---- Contrast and screenshots ------------------------------------------------------------------------------

for (const [form, options] of [
  ["desktop", { viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 }],
  ["phone", { ...devices["iPhone 13"] }],
]) {
  for (const scheme of ["light", "dark"]) {
    test(`voice_contrast_and_screenshots_${form}_${scheme}`, async () => {
      const c = await newContext({ ...options, colorScheme: scheme });
      try {
        const pg = await c.newPage();
        await signIn(pg);
        await button("Speak", pg).waitFor({ state: "visible" });
        assertContrast(await drawnColours(pg), `${form} ${scheme}, idle`);
        await shot(pg, `composer-${form}-${scheme}-idle`);

        await button("Speak", pg).click();
        await visible("Recording", pg);
        await pg.waitForTimeout(700);
        assertContrast(await drawnColours(pg), `${form} ${scheme}, recording`, ["Recording", "Cancel"]);
        await shot(pg, `composer-${form}-${scheme}-recording`);

        // Hold the answer, to see "Turning your words into text…".
        mock.state.voice.speechDelay = 1500;
        await button("Stop recording", pg).click();
        await visible("Turning your words into text", pg);
        assertContrast(await drawnColours(pg), `${form} ${scheme}, working`, ["Turning your words into text…"]);
        await shot(pg, `composer-${form}-${scheme}-working`);
        await until(async () => (await field(pg, "Question").inputValue()) === SPOKEN, "the words in the box");

        // An error row.
        mock.state.voice.speechDelay = 0;
        mock.state.voice.speechError = [502, "speech_unavailable", "the speech provider failed"];
        await speak(pg, 400);
        await visible("Couldn't turn your words into text just now.", pg);
        assertContrast(await drawnColours(pg), `${form} ${scheme}, error`, ["Try again", "Dismiss"]);
        await shot(pg, `composer-${form}-${scheme}-error`);
      } finally {
        await c.close();
      }
    });
  }
}
