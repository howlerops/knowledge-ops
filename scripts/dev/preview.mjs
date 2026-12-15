// Take the "before" or "after" picture of a change request, and zip the "after" build
// (docs/specs/0222 rule 12). Runs in the preview job, from the checkout of github.sha; the
// build it serves may be code the agent wrote, and the job holds nothing worth stealing.
//
// usage: node scripts/dev/preview.mjs --static DIR --mock MOCK_API_MJS --request REQUEST_DIR
//                                     --out PNG [--zip ZIP]
//
//   --static   the built web UI (apps/ui/.nsh/out/KnowledgeOps of that tree)
//   --mock     apps/ui/tests/mock-api.mjs of the github.sha checkout (never the agent's)
//   --request  route.txt and pointed.txt from prepare_request.py
//   --out      the window screenshot (PNG); taken again at device scale 1 when over 1 MiB
//   --zip      also zip DIR: entries sorted, fixed times, regular files only
//
// Needs Playwright (NODE_PATH, as ui.yml installs it) only to take the picture; the exported
// functions below need nothing but Node.
import fs from "node:fs";
import path from "node:path";
import zlib from "node:zlib";
import { createRequire } from "node:module";
import { pathToFileURL } from "node:url";

const MAX_ROUTE = 512;
const MAX_PNG = 1024 * 1024;
export const DEFAULT_VIEW = Object.freeze({ width: 1280, height: 800, theme: "light" });

/** The route to open: a same-site path of [A-Za-z0-9/_.~?=&%-], else "/". */
export function safeRoute(text) {
  const route = String(text ?? "").trim();
  if (route.length === 0 || route.length > MAX_ROUTE) return "/";
  if (!route.startsWith("/") || route.startsWith("//")) return "/";
  if (!/^[A-Za-z0-9/_.~?=&%-]+$/.test(route)) return "/";
  return route;
}

/** Viewport and theme from pointed.txt (`viewport WxH`, `light|dark theme`), else 1280x800 light. */
export function viewOf(pointed) {
  const text = String(pointed ?? "");
  const view = { ...DEFAULT_VIEW };
  // The server writes the viewport and theme last; text quoted from the page comes before them.
  const last = (re) => [...text.matchAll(re)].pop();
  const size = last(/\bviewport (\d{3,4})x(\d{3,4})\b/g);
  if (size) {
    const width = Number(size[1]);
    const height = Number(size[2]);
    if (width >= 320 && width <= 3840 && height >= 320 && height <= 2160) Object.assign(view, { width, height });
  }
  const theme = last(/\b(light|dark) theme\b/g);
  if (theme) view.theme = theme[1];
  return view;
}

const CRC_TABLE = (() => {
  const t = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    t[n] = c >>> 0;
  }
  return t;
})();

function crc32(buf) {
  let c = 0xffffffff;
  for (let i = 0; i < buf.length; i++) c = CRC_TABLE[(c ^ buf[i]) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

/** Regular files under `dir`, as sorted "/"-separated relative names. Links are left out. */
function filesOf(dir) {
  const out = [];
  const walk = (rel) => {
    for (const entry of fs.readdirSync(path.join(dir, rel), { withFileTypes: true })) {
      const name = rel ? `${rel}/${entry.name}` : entry.name;
      if (entry.isDirectory()) walk(name);
      else if (entry.isFile()) out.push(name);
    }
  };
  walk("");
  return out.sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
}

/** A zip of `dir` that is the same bytes for the same files: sorted entries, 1980-01-01 00:00. */
export function zipDir(dir) {
  const DOS_TIME = 0;
  const DOS_DATE = (0 << 9) | (1 << 5) | 1;
  const locals = [];
  const centrals = [];
  let offset = 0;
  for (const name of filesOf(dir)) {
    const data = fs.readFileSync(path.join(dir, name));
    const packed = zlib.deflateRawSync(data, { level: 9 });
    const nameBuf = Buffer.from(name, "utf8");
    const crc = crc32(data);
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(0x0800, 6); // names are UTF-8
    local.writeUInt16LE(8, 8); // deflate
    local.writeUInt16LE(DOS_TIME, 10);
    local.writeUInt16LE(DOS_DATE, 12);
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(packed.length, 18);
    local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(nameBuf.length, 26);
    local.writeUInt16LE(0, 28);
    const central = Buffer.alloc(46);
    central.writeUInt32LE(0x02014b50, 0);
    central.writeUInt16LE(0x031e, 4); // made by: Unix, 3.0
    central.writeUInt16LE(20, 6);
    central.writeUInt16LE(0x0800, 8);
    central.writeUInt16LE(8, 10);
    central.writeUInt16LE(DOS_TIME, 12);
    central.writeUInt16LE(DOS_DATE, 14);
    central.writeUInt32LE(crc, 16);
    central.writeUInt32LE(packed.length, 20);
    central.writeUInt32LE(data.length, 24);
    central.writeUInt16LE(nameBuf.length, 28);
    central.writeUInt32LE((0o100644 << 16) >>> 0, 38); // a regular file, rw-r--r--
    central.writeUInt32LE(offset, 42);
    locals.push(local, nameBuf, packed);
    centrals.push(central, nameBuf);
    offset += local.length + nameBuf.length + packed.length;
  }
  const centralBuf = Buffer.concat(centrals);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(centrals.length / 2, 8);
  end.writeUInt16LE(centrals.length / 2, 10);
  end.writeUInt32LE(centralBuf.length, 12);
  end.writeUInt32LE(offset, 16);
  return Buffer.concat([...locals, centralBuf, end]);
}

function args(argv) {
  const out = {};
  for (let i = 0; i < argv.length; i += 2) {
    const key = argv[i];
    if (!["--static", "--mock", "--request", "--out", "--zip"].includes(key) || i + 1 >= argv.length) {
      throw new Error("usage: preview.mjs --static DIR --mock MOCK_API_MJS --request REQUEST_DIR --out PNG [--zip ZIP]");
    }
    out[key.slice(2)] = argv[i + 1];
  }
  for (const key of ["static", "mock", "request", "out"]) if (!out[key]) throw new Error(`--${key} is missing`);
  return out;
}

const readOr = (file, fallback) => {
  try {
    return fs.readFileSync(file, "utf8");
  } catch {
    return fallback;
  }
};

async function picture(opts) {
  const require = createRequire(import.meta.url);
  const { chromium } = require("playwright");
  const { startMock } = await import(pathToFileURL(path.resolve(opts.mock)).href);
  const route = safeRoute(readOr(path.join(opts.request, "route.txt"), "/"));
  const view = viewOf(readOr(path.join(opts.request, "pointed.txt"), ""));
  const mock = await startMock({ staticDir: path.resolve(opts.static) });
  const browser = await chromium.launch();
  try {
    for (const scale of [2, 1]) {
      const ctx = await browser.newContext({
        viewport: { width: view.width, height: view.height },
        deviceScaleFactor: scale,
        colorScheme: view.theme,
      });
      const page = await ctx.newPage();
      page.setDefaultTimeout(20000);
      // Sign in with a mock dev token, as the UI suites do, then open the request's page.
      await page.goto(mock.url + "/");
      await page.locator('input[aria-label="Dev token"]').fill("ann-token");
      await page.getByRole("button", { name: "Sign in" }).click();
      await page.waitForLoadState("networkidle").catch(() => {});
      await page.goto(mock.url + route);
      await page.waitForLoadState("networkidle").catch(() => {});
      await page.waitForTimeout(500);
      await page.screenshot({ path: opts.out });
      await ctx.close();
      if (fs.statSync(opts.out).size <= MAX_PNG) break;
    }
  } finally {
    await browser.close();
    await mock.close();
  }
  console.log(`picture: ${route} at ${view.width}x${view.height}, ${view.theme} theme`);
}

async function main() {
  const opts = args(process.argv.slice(2));
  if (opts.zip) {
    if (!fs.existsSync(path.join(opts.static, "index.html"))) throw new Error("the build has no index.html");
    fs.writeFileSync(opts.zip, zipDir(opts.static));
    console.log(`bundle: ${fs.statSync(opts.zip).size} bytes`);
  }
  await picture(opts);
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  main().catch((e) => {
    console.log(`::error::The preview could not be made: ${e.message}`);
    process.exit(1);
  });
}
