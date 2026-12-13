// The page host (nsh.json `web.host`): runs once on the web page, before the app starts, with the DOM.
// nsh 0.8.0 writes the page's own colours as fixed white and black (`html, body` background, the
// `theme-color` metas, the manifest) and sizes the app's box as a fixed element with `inset: 0`. This file
// fixes, on the page and not in the app, what that gets wrong on a phone (spec 0197):
//
//  1. The app's box is `100dvh` tall, so it follows Safari's toolbar as it shows and hides, and takes the
//     full-height box (`bottom: auto`), not one measured once.
//  2. Whatever the app's box does not cover (the strip under Safari's floating toolbar, which Safari draws
//     the page's own background in) is the colour of the wash at the app's edge, not white or black: the
//     `html` background is the wash's colours along its bottom edge (and along its top edge, for the stretch under the status bar).
//  3. `theme-color` (the status bar area in Safari before iOS 26 and in Chrome) is the wash's top-edge colour.
//  4. Text is measured as the DOM draws it (spec 0203, `measureTextInTheDom` below). nsh lays text out from canvas
//     measurements and draws it in DOM runs; on a screen with a pixel ratio above 1 it measures at the font size
//     times the ratio, and a font whose widths depend on its size (SF, the system font of an iPhone, switches
//     optical size and tracking with the size) is measured at the wrong one. Runs then pass the ends of their boxes.
//
// The edge colours are read from the app's own drawing (the root's background and the wash's three pools,
// which are plain elements), so a person's own colours and the look (Classic has no wash) are followed
// without a second copy of the numbers.
//
// An open sheet or dialog that reaches the app's top or bottom edge counts too (the dev panel, the Vault's
// item sheet, the document panel): its background is laid over the wash where it touches the edge, so the
// strips beyond the app (under Safari's toolbar and status bar) carry on in the sheet's colour instead of
// stopping in a line at its edge (the owner's iPhone screenshot of "Request a change", 2026-12-13).
//
//  5. The microphone (spec 0213, docs/spikes/0213-host-recorder.md). nsh 0.8 has no audio capture in TSX, so the
//     app calls this host through `nsh/host` (`host.call("record.start" | "record.status" | "record.stop" |
//     "record.cancel")`, granted by `capabilities.host` in nsh.json). The page records with `getUserMedia` and
//     `MediaRecorder`, and on stop converts the recording to 16 kHz mono 16-bit WAV here (decoded by an
//     `OfflineAudioContext` at 16 kHz), so the server reads it without ffmpeg. The bytes go back to the app as
//     base64 (a host call answers JSON only), and the app uploads them. At most 120 s or 24 MB; the microphone
//     is released at once on stop, cancel or the limit.

const TOP = 0;
const BOTTOM = 1;
const SAMPLES = 9;

/** "rgb(1, 2, 3)" or "rgba(1, 2, 3, .4)" as [r, g, b, a]. */
function parse(color) {
  const m = /rgba?\(([^)]+)\)/.exec(color || "");
  if (!m) return null;
  const p = m[1].split(/[ ,/]+/).filter(Boolean).map(Number);
  return [p[0], p[1], p[2], p.length > 3 ? p[3] : 1];
}

/** `top` over `under`, both [r, g, b, a] (alpha of `top` scaled by `k`). */
function over(under, top, k) {
  const a = top[3] * k;
  return [0, 1, 2].map((i) => under[i] * (1 - a) + top[i] * a).concat([1]);
}

const css = (c) => `rgb(${c.slice(0, 3).map((v) => Math.round(v)).join(",")})`;

/** The app's root box, its background colour and the wash's pools (elements with a radial mask). */
function find() {
  const root = document.querySelector("#app .nsh-root");
  if (!root) return null;
  const canvas = [...root.children].find((c) => c.classList.contains("nsh-v"));
  const base = canvas && parse(getComputedStyle(canvas).backgroundColor);
  if (!canvas || !base || base[3] === 0) return null;
  const wash = canvas.querySelector(":scope > .nsh-inert");
  const pools = wash ? [...wash.children] : [];
  return { canvas, base, wash, pools };
}

/** The colours of the app along its top or bottom edge: `SAMPLES` of them, left to right. */
function edge(found, which) {
  const box = found.canvas.getBoundingClientRect();
  const y = which === TOP ? 0 : box.height;
  const out = [];
  for (let s = 0; s < SAMPLES; s++) {
    const x = (box.width * s) / (SAMPLES - 1);
    let c = found.base.slice();
    for (const pool of found.pools) {
      const color = parse(getComputedStyle(pool).backgroundColor);
      if (!color || color[3] === 0) continue;
      const r = pool.getBoundingClientRect();
      const radius = Math.min(r.width, r.height) / 2;
      const d = Math.hypot(box.left + x - (r.left + r.width / 2), box.top + y - (r.top + r.height / 2));
      const k = Math.max(0, 1 - d / radius);
      if (k > 0) c = over(c, color, k);
    }
    // An open sheet at this point of the edge, one pixel inside it.
    const px = box.left + Math.min(Math.max(x, 1), box.width - 1);
    const py = which === TOP ? box.top + 1 : box.top + box.height - 1;
    out.push(modalOver(c, px, py));
  }
  return out;
}

/**
 * `under` with whatever open sheet or dialog (`.nsh-modal`) covers the point (x, y) laid over it: from the bottom up (a
 * dimming backdrop, a translucent material), up to and including the first opaque layer, which is the sheet's own surface.
 * What sits on that surface (a card, a field near the edge) is the sheet's content, not its colour, and is left out. The
 * app's own views are already in `under`.
 */
function modalOver(under, x, y) {
  if (typeof document.elementsFromPoint !== "function") return under;
  const layers = [];
  for (const el of document.elementsFromPoint(x, y)) {
    if (!el.closest?.(".nsh-modal")) break;
    const bg = parse(getComputedStyle(el).backgroundColor);
    if (bg && bg[3] > 0) layers.push(bg);
  }
  let c = under;
  for (let i = layers.length - 1; i >= 0; i--) {
    c = over(c, layers[i], 1);
    if (layers[i][3] >= 1) break;
  }
  return c;
}

/** The average of a row of colours. */
const mean = (row) => [0, 1, 2].map((i) => row.reduce((a, c) => a + c[i], 0) / row.length);
/** A row of colours as a left-to-right gradient. */
const across = (row) => `linear-gradient(to right, ${row.map(css).join(", ")})`;

/**
 * nsh 0.8.0 (`crates/nsh-platform-web/web/nsh.js`, `measureWidth`) measures a word with a canvas context whose
 * `font` is the run's font at its size TIMES `devicePixelRatio`, and divides the width by the ratio (a fix for hinted
 * fonts at a ratio of 1.25 or 1.5). The DOM then draws the run at the plain size. For a font whose advance widths are
 * not proportional to its size the two differ: a font with an optical-size axis (`opsz`) or size-dependent tracking,
 * such as the system font on iOS and macOS (`-apple-system`: SF Pro Text below 20 pt, Display above, each with its
 * own tracking), is measured as its larger, tighter cut. At a ratio of 3 (an iPhone) 16 px text is measured as 48 px
 * text; the run is placed and wrapped at that narrower width and drawn wider, past the end of its line and over the
 * word after it (the owner's screenshots, docs/feedback/2026-12-11-phone). Reproduced in Chromium with a variable font
 * that has `opsz` at a ratio of 2 and 3 (`apps/ui/tests/ui.test.mjs`, "ui_text_is_measured_as_the_dom_draws_it").
 *
 * The page cannot change what the engine asks; it can change what the measuring context answers. The engine's
 * measuring context is the one canvas element it never attaches to the page. For it, `measureText` here returns the
 * width of the same string in the DOM, in a hidden span at the unscaled size and with the run's own `font` (what
 * `.nsh-run` is drawn with: `white-space: pre`, `letter-spacing: normal`, the engine adds spacing itself), times the
 * ratio so that the engine's own division gives the DOM's width. Everything else of the metrics (the ascent that
 * `metrics()` asks of the unscaled font) stays the canvas's. A ratio of 1 needs nothing: canvas and DOM share a size.
 */
function measureTextInTheDom() {
  const proto = globalThis.CanvasRenderingContext2D?.prototype;
  if (!proto || proto.__koDomMeasure || !document.body) return;
  const canvasMeasure = proto.measureText;
  let span = null;
  const probe = () => {
    if (span?.isConnected) return span;
    const box = document.createElement("div");
    box.setAttribute("aria-hidden", "true");
    box.style.cssText = "position:fixed;left:0;top:0;width:0;height:0;overflow:hidden;visibility:hidden;pointer-events:none;contain:strict";
    span = document.createElement("span");
    span.style.cssText = "position:absolute;left:0;top:0;white-space:pre;letter-spacing:normal;word-spacing:normal;text-transform:none";
    box.append(span);
    document.body.append(box);
    return span;
  };
  proto.measureText = function (text) {
    const metrics = canvasMeasure.call(this, text);
    const ratio = typeof devicePixelRatio === "number" ? devicePixelRatio : 1;
    // An element in the page is somebody's drawing canvas; one never attached (or an OffscreenCanvas) is nsh's.
    if (ratio === 1 || !(ratio > 0) || this.canvas?.isConnected !== false || text === "Hg") return metrics;
    try {
      const el = probe();
      el.style.font = this.font.replace(/(\d*\.?\d+)px/, (_, size) => `${size / ratio}px`);
      if (el.style.font === "") return metrics;
      el.textContent = text;
      const width = el.getBoundingClientRect().width * ratio;
      try {
        Object.defineProperty(metrics, "width", { value: width });
      } catch {
        // `width` is not ours to redefine (another script defined it first): the same numbers in a plain object.
        const copy = {};
        for (const key in metrics) copy[key] = metrics[key];
        copy.width = width;
        return copy;
      }
    } catch {
      /* the canvas's own answer stands */
    }
    return metrics;
  };
  proto.__koDomMeasure = true;
}

// ------------------------------------------------------------------------------------------ the recorder (5.)

/** The longest recording, and the most bytes one may take, whichever comes first (spec 0213 rule 2). */
const RECORD_MAX_MS = 120000;
const RECORD_MAX_BYTES = 24 * 1024 * 1024;
/** What the server's whisper.cpp reads directly. */
const WAV_RATE = 16000;
/** The container types tried, in order: Chrome and Firefox take the first, Safari the second. */
const RECORD_TYPES = ["audio/webm;codecs=opus", "audio/mp4", "audio/ogg;codecs=opus", "audio/ogg"];

/** An error the app reads by its message: `denied`, `no_microphone`, `unavailable`, `busy`, `not_recording`. */
const recordError = (code) => new Error(code);

/** Mono 16-bit PCM samples (`Float32Array` in [-1, 1]) as a WAV file. */
function wavFile(samples, rate) {
  const out = new DataView(new ArrayBuffer(44 + samples.length * 2));
  const ascii = (at, s) => {
    for (let i = 0; i < s.length; i++) out.setUint8(at + i, s.charCodeAt(i));
  };
  ascii(0, "RIFF");
  out.setUint32(4, 36 + samples.length * 2, true);
  ascii(8, "WAVE");
  ascii(12, "fmt ");
  out.setUint32(16, 16, true);
  out.setUint16(20, 1, true); // PCM
  out.setUint16(22, 1, true); // mono
  out.setUint32(24, rate, true);
  out.setUint32(28, rate * 2, true);
  out.setUint16(32, 2, true);
  out.setUint16(34, 16, true);
  ascii(36, "data");
  out.setUint32(40, samples.length * 2, true);
  for (let i = 0; i < samples.length; i++) {
    const v = Math.max(-1, Math.min(1, samples[i]));
    out.setInt16(44 + i * 2, v < 0 ? v * 0x8000 : v * 0x7fff, true);
  }
  return new Uint8Array(out.buffer);
}

/** A recording (any type the browser decodes) as 16 kHz mono WAV, or null when the browser cannot decode it. */
async function toWav(blob) {
  const Offline = globalThis.OfflineAudioContext || globalThis.webkitOfflineAudioContext;
  if (!Offline) return null;
  const data = await blob.arrayBuffer();
  // `decodeAudioData` resamples to the context's rate.
  const ctx = new Offline(1, 1, WAV_RATE);
  const audio = await new Promise((resolve, reject) => {
    const p = ctx.decodeAudioData(data, resolve, reject);
    if (p && typeof p.then === "function") p.then(resolve, reject);
  });
  const n = audio.length;
  const mono = new Float32Array(n);
  for (let c = 0; c < audio.numberOfChannels; c++) {
    const ch = audio.getChannelData(c);
    for (let i = 0; i < n; i++) mono[i] += ch[i] / audio.numberOfChannels;
  }
  if (audio.sampleRate === WAV_RATE) return wavFile(mono, WAV_RATE);
  // A browser that kept the file's own rate: linear interpolation to 16 kHz.
  const ratio = audio.sampleRate / WAV_RATE;
  const resampled = new Float32Array(Math.floor(n / ratio));
  for (let i = 0; i < resampled.length; i++) {
    const pos = i * ratio;
    const j = Math.floor(pos);
    const a = mono[j] ?? 0;
    const b = mono[j + 1] ?? a;
    resampled[i] = a + (b - a) * (pos - j);
  }
  return wavFile(resampled, WAV_RATE);
}

function base64(bytes) {
  let s = "";
  for (let i = 0; i < bytes.length; i += 0x8000) s += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000));
  return btoa(s);
}

/** The recorder behind `record.*`: one recording at a time. */
function createRecorder() {
  let session = null;

  const release = (s) => {
    for (const t of s.stream.getTracks()) t.stop();
    if (s.ctx) s.ctx.close?.().catch?.(() => {});
    s.ctx = null;
    s.analyser = null;
  };

  /** Ends the recording (the microphone is released at once); its bytes come with `s.done`. */
  const finish = (s, reason) => {
    if (s.ended !== null) return;
    s.ended = performance.now();
    s.reason = reason;
    clearTimeout(s.timer);
    try {
      if (s.media.state !== "inactive") s.media.stop();
    } catch {
      /* already stopped */
    }
    release(s);
  };

  /** The loudness now, 0 to 1, or null where the page cannot measure it (an audio context the browser kept suspended). */
  const level = (s) => {
    if (!s.analyser || s.ctx?.state !== "running") return null;
    s.analyser.getFloatTimeDomainData(s.buf);
    let sum = 0;
    for (let i = 0; i < s.buf.length; i++) sum += s.buf[i] * s.buf[i];
    const rms = Math.sqrt(sum / s.buf.length);
    return Math.min(1, rms * 5);
  };

  async function start(args) {
    if (session) throw recordError("busy");
    if (!navigator.mediaDevices?.getUserMedia || typeof MediaRecorder === "undefined") throw recordError("unavailable");
    let stream;
    try {
      stream = await navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true } });
    } catch (e) {
      const name = e?.name ?? "";
      throw recordError(name === "NotAllowedError" || name === "SecurityError" ? "denied" : name === "NotFoundError" ? "no_microphone" : "unavailable");
    }
    if (session) {
      for (const t of stream.getTracks()) t.stop();
      throw recordError("busy");
    }
    const type = RECORD_TYPES.find((t) => MediaRecorder.isTypeSupported?.(t)) ?? "";
    let media;
    try {
      media = new MediaRecorder(stream, type ? { mimeType: type } : undefined);
    } catch {
      for (const t of stream.getTracks()) t.stop();
      throw recordError("unavailable");
    }
    const maxMs = Math.min(RECORD_MAX_MS, Math.max(1000, Number(args?.maxMs) || RECORD_MAX_MS));
    const s = { stream, media, chunks: [], bytes: 0, started: performance.now(), ended: null, reason: null, ctx: null, analyser: null, buf: null, timer: 0 };
    s.done = new Promise((resolve) => {
      media.onstop = () => resolve(new Blob(s.chunks, { type: media.mimeType || type || "audio/webm" }));
    });
    media.ondataavailable = (e) => {
      if (!e.data?.size) return;
      s.chunks.push(e.data);
      s.bytes += e.data.size;
      if (s.bytes >= RECORD_MAX_BYTES) finish(s, "size");
    };
    media.start(1000);
    try {
      const Ctx = globalThis.AudioContext || globalThis.webkitAudioContext;
      s.ctx = new Ctx();
      s.analyser = s.ctx.createAnalyser();
      s.analyser.fftSize = 1024;
      s.buf = new Float32Array(s.analyser.fftSize);
      s.ctx.createMediaStreamSource(stream).connect(s.analyser);
      s.ctx.resume?.().catch?.(() => {});
    } catch {
      // No meter: the recording does not need it.
      s.analyser = null;
    }
    s.timer = setTimeout(() => finish(s, "time"), maxMs);
    session = s;
    return { recording: true, mime: media.mimeType || type, maxMs };
  }

  function status() {
    const s = session;
    if (!s) return { recording: false, elapsedMs: 0, level: null, reason: null };
    const now = s.ended ?? performance.now();
    return { recording: s.ended === null, elapsedMs: Math.round(now - s.started), level: s.ended === null ? level(s) : null, reason: s.reason };
  }

  async function stop() {
    const s = session;
    if (!s) throw recordError("not_recording");
    finish(s, s.reason ?? "stop");
    const blob = await s.done;
    session = null;
    const durationMs = Math.round(s.ended - s.started);
    let wav = null;
    try {
      wav = await toWav(blob);
    } catch {
      wav = null; // sent as recorded: the server decodes it with ffmpeg
    }
    const bytes = wav ?? new Uint8Array(await blob.arrayBuffer());
    const mime = wav ? "audio/wav" : (blob.type || "audio/webm").split(";")[0];
    return { mime, audio: base64(bytes), bytes: bytes.length, durationMs, reason: s.reason };
  }

  function cancel() {
    const s = session;
    if (s) {
      finish(s, "cancel");
      session = null;
    }
    return { cancelled: Boolean(s) };
  }

  return { start, status, stop, cancel };
}

export async function createHost() {
  const html = document.documentElement;
  measureTextInTheDom();
  // iOS Safari may enlarge text it judges too small (`-webkit-text-size-adjust: auto`), in the DOM and not on canvas;
  // none of the page's own sizes should move.
  html.style.setProperty("-webkit-text-size-adjust", "100%");
  html.style.setProperty("text-size-adjust", "100%");
  const app = document.getElementById("app");
  const theme = document.createElement("meta");
  theme.name = "theme-color";
  let applied = "";

  // 1. The app's box fills the dynamic viewport. `100vh` first for a browser without `dvh`.
  if (app) {
    app.style.bottom = "auto";
    app.style.height = "100vh";
    app.style.height = "100dvh";
  }

  function paint() {
    const found = find();
    if (!found) return false;
    const top = edge(found, TOP);
    const bottom = edge(found, BOTTOM);
    const key = top.map(css).join() + bottom.map(css).join();
    if (key === applied) return true;
    applied = key;
    // 2. The page's own background, beyond the app's box (Safari draws it beside its toolbar, and under the status bar):
    // the wash's colours along the bottom edge, and along the top edge for the first stretch down from it.
    html.style.background = `${across(top)} top / 100% 160px no-repeat, ${across(bottom)}, ${css(mean(bottom))}`;
    document.body.style.background = "transparent";
    // 3. The browser's colour for its own bars.
    for (const m of document.querySelectorAll('meta[name="theme-color"]')) m.remove();
    theme.content = css(mean(top));
    document.head.append(theme);
    return true;
  }

  let queued = false;
  const soon = () => {
    if (queued) return;
    queued = true;
    requestAnimationFrame(() => {
      queued = false;
      paint();
    });
  };

  // The wash is drawn once the app has started (and again for a new look or size): look until it is there,
  // then follow its pools and the page's colour scheme and size.
  let watching = null;
  const look = () => {
    const found = find();
    if (found && found.wash && watching !== found.wash) {
      watching = found.wash;
      new MutationObserver(soon).observe(found.wash, { attributes: true, subtree: true, attributeFilter: ["style", "class"] });
    }
    paint();
  };
  // A sheet opening or closing: paint now and again as it slides (nsh's modal motion is about a third of a second).
  const modalNode = (n) => n.nodeType === 1 && n.classList.contains("nsh-modal");
  const settle = () => {
    soon();
    for (const ms of [200, 450, 800]) setTimeout(soon, ms);
  };
  if (app) {
    new MutationObserver((records) => {
      if (records.some((r) => [...r.addedNodes, ...r.removedNodes].some(modalNode))) settle();
    }).observe(app, { childList: true, subtree: true });
  }
  const timer = setInterval(look, 250);
  setTimeout(() => clearInterval(timer), 120000);
  setInterval(look, 4000); // a change of the person's own colours, or a look, that no event announces
  addEventListener("resize", soon);
  visualViewport?.addEventListener("resize", soon);
  matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => {
    applied = "";
    setTimeout(look, 150);
    setTimeout(look, 700);
  });

  const recorder = createRecorder();
  // A page that goes away mid-recording leaves no microphone on.
  addEventListener("pagehide", () => recorder.cancel());

  return {
    call(name, args) {
      switch (name) {
        case "record.start":
          return recorder.start(args);
        case "record.status":
          return recorder.status();
        case "record.stop":
          return recorder.stop();
        case "record.cancel":
          return recorder.cancel();
        default:
          throw new Error(`this page host has no function ${name}`);
      }
    },
    post(name) {
      if (name === "record.cancel") recorder.cancel();
    },
  };
}
