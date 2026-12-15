// How long the app takes to show its first screen: `node apps/ui/tests/perf.mjs <origin> [label]`.
// Opens the origin in Chromium as a phone would (a slower network and a slower CPU), three times:
// once with an empty cache and twice more with the cache kept. For each load it prints when the
// page's HTML arrived, the first paint (the loading spinner), when the runtime's WebAssembly was
// fetched and compiled, when the app's own code ran, and when the first screen's text was visible.
// Nothing is clicked and nothing is sent: it only loads the page. Prints one JSON line per load,
// starting with "PERF ", so a CI log can be searched for it.
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
const { chromium } = require("playwright");

const origin = process.argv[2];
const label = process.argv[3] ?? origin;
if (!origin) {
  console.error("usage: node perf.mjs <origin> [label]");
  process.exit(2);
}
const PROFILES = {
  // A phone on a good 4G connection: about 9 Mbit/s down, 60 ms round trip, a CPU 4 times slower.
  phone: { latency: 60, down: (9 * 1024 * 1024) / 8, up: (1.5 * 1024 * 1024) / 8, cpu: 4 },
  // A desktop on a fast connection: no throttling.
  desktop: { latency: 0, down: -1, up: -1, cpu: 1 },
};
const which = (process.env.PERF_PROFILES ?? "phone,desktop").split(",");
const LOADS = Number(process.env.PERF_LOADS ?? 3);

// Runs in the page before anything else: times every WebAssembly compile and the first
// moment the app's root has content, and records the first visible text.
const probe = () => {
  const t = (window.__perf = { wasm: [], firstContent: null, firstText: null });
  const W = WebAssembly;
  for (const name of ["instantiateStreaming", "compileStreaming", "instantiate", "compile"]) {
    const orig = W[name];
    if (typeof orig !== "function") continue;
    W[name] = function (...args) {
      const start = performance.now();
      const p = orig.apply(this, args);
      Promise.resolve(p).then(() => t.wasm.push({ name, start, end: performance.now() }), () => {});
      return p;
    };
  }
  const look = () => {
    const app = document.getElementById("app");
    if (app && t.firstContent === null && app.childElementCount > 0) t.firstContent = performance.now();
    const text = app ? (app.innerText || "").trim() : "";
    if (t.firstText === null && text.length > 0) {
      t.firstText = performance.now();
      t.text = text.slice(0, 60).replace(/\s+/g, " ");
      return;
    }
    requestAnimationFrame(look);
  };
  requestAnimationFrame(look);
};

async function load(browser, ctx, profileName, n) {
  const p = PROFILES[profileName];
  const page = await ctx.newPage();
  const cdp = await ctx.newCDPSession(page);
  await cdp.send("Network.enable");
  await cdp.send("Network.emulateNetworkConditions", {
    offline: false, latency: p.latency, downloadThroughput: p.down, uploadThroughput: p.up,
  });
  await cdp.send("Emulation.setCPUThrottlingRate", { rate: p.cpu });
  await page.addInitScript(probe);
  const started = Date.now();
  await page.goto(origin, { waitUntil: "commit", timeout: 120000 });
  await page.waitForFunction(() => window.__perf && window.__perf.firstText !== null, null, { timeout: 120000, polling: 100 });
  await page.waitForTimeout(300);
  const r = await page.evaluate(() => {
    const nav = performance.getEntriesByType("navigation")[0];
    const paint = Object.fromEntries(performance.getEntriesByType("paint").map((e) => [e.name, Math.round(e.startTime)]));
    const res = performance.getEntriesByType("resource").map((e) => ({
      name: new URL(e.name).pathname,
      start: Math.round(e.startTime),
      end: Math.round(e.responseEnd),
      kb: Math.round((e.transferSize || 0) / 1024),
      cached: e.transferSize === 0 && e.decodedBodySize > 0,
    }));
    const p = window.__perf;
    return {
      htmlArrived: Math.round(nav.responseStart),
      htmlDone: Math.round(nav.responseEnd),
      firstPaint: paint["first-paint"] ?? null,
      firstContentfulPaint: paint["first-contentful-paint"] ?? null,
      wasmCompile: p.wasm.map((w) => ({ name: w.name, start: Math.round(w.start), ms: Math.round(w.end - w.start) })),
      appContent: p.firstContent === null ? null : Math.round(p.firstContent),
      firstText: Math.round(p.firstText),
      text: p.text,
      resources: res,
    };
  });
  r.wall = Date.now() - started;
  console.log("PERF " + JSON.stringify({ label, profile: profileName, load: n, cache: n === 1 ? "empty" : "kept", ...r }));
  await page.close();
}

const browser = await chromium.launch();
for (const name of which) {
  const ctx = await browser.newContext({ viewport: name === "phone" ? { width: 390, height: 844 } : { width: 1440, height: 900 } });
  for (let n = 1; n <= LOADS; n++) await load(browser, ctx, name, n);
  await ctx.close();
}
await browser.close();
