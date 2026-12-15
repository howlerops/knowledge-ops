// Prepares the edge deploy from the built web UI (docs/DEPLOY-EDGE.md):
//
// 1. copies apps/ui/.nsh/out/KnowledgeOps (or UI_OUT_DIR) into deploy/cloudflare/dist, leaving out
//    the precompressed .br/.gz siblings (Cloudflare compresses by itself, and a sibling would be
//    served as a file of its own with the wrong type);
// 2. writes dist/_headers: the security headers of every UI response and the cache rule of
//    crates/api/src/ui.rs (content-hashed names cached for a year as immutable, everything else
//    `no-cache`), for the files the edge serves without running the Worker;
// 3. writes build/headers.js, the same security headers for the responses the Worker makes itself
//    (the app shell and the 404 of a missing file).
//
// The content-security policy is read from crates/api/src/ui.rs (`UI_CSP`), and so is the
// Permissions-Policy when ui.rs has one, so the edge never drifts from the origin. Runs with no
// network and no Cloudflare account.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const edge = path.resolve(here, "..");
const repo = path.resolve(edge, "..", "..");
const src = path.resolve(process.env.UI_OUT_DIR ?? path.join(repo, "apps", "ui", ".nsh", "out", "KnowledgeOps"));
const dist = path.resolve(process.env.EDGE_DIST_DIR ?? path.join(edge, "dist"));
const buildDir = path.join(edge, "build");
const uiRs = path.join(repo, "crates", "api", "src", "ui.rs");

// Cloudflare's own limit on _headers rules (Workers static assets, "Headers"): 100.
const MAX_RULES = 100;
// The Permissions-Policy the UI needs when ui.rs does not (yet) carry one: the voice interview
// records from the microphone of the page itself and nothing else.
const DEFAULT_PERMISSIONS = "microphone=(self)";

function fail(msg) {
  console.error(`prepare: ${msg}`);
  process.exit(1);
}

/** A Rust string literal's value, with `\` line continuations folded as rustc does. */
function rustString(body) {
  return body
    .replace(/\\\r?\n\s*/g, "")
    .replace(/\\"/g, '"')
    .replace(/\\\\/g, "\\");
}

function readCsp(rs) {
  const m = /pub const UI_CSP: &str = "((?:[^"\\]|\\[\s\S])*)";/.exec(rs);
  if (!m) fail(`could not find UI_CSP in ${uiRs}`);
  return rustString(m[1]);
}

function readPermissions(rs) {
  // Any string literal in ui.rs that looks like a Permissions-Policy value naming the microphone.
  const m = /"((?:[a-z-]+=\([^)"]*\)(?:,\s*)?)*microphone=\([^)"]*\)(?:,\s*[a-z-]+=\([^)"]*\))*)"/.exec(rs);
  return m ? rustString(m[1]) : null;
}

/** Same rule as `is_hashed` in ui.rs: a dot-separated part (not the first or last) of 8 to 64 hex digits. */
function isHashed(name) {
  const parts = name.split(".");
  return parts.length >= 3 && parts.slice(1, -1).some((p) => p.length >= 8 && p.length <= 64 && /^[0-9a-fA-F]+$/.test(p));
}

function copyTree(from, to, rel = "", out = []) {
  fs.mkdirSync(to, { recursive: true });
  for (const entry of fs.readdirSync(from, { withFileTypes: true })) {
    const s = path.join(from, entry.name);
    const d = path.join(to, entry.name);
    const r = rel ? `${rel}/${entry.name}` : entry.name;
    if (entry.isSymbolicLink()) continue; // ui.rs never serves a link out of the directory either
    if (entry.isDirectory()) {
      copyTree(s, d, r, out);
    } else if (entry.isFile()) {
      if (/\.(br|gz)$/.test(entry.name)) continue;
      if (entry.name === "_headers" || entry.name === "_redirects" || entry.name === ".assetsignore") {
        fail(`the UI build has a file named ${r}, which Cloudflare would read as its own configuration`);
      }
      fs.copyFileSync(s, d);
      out.push(r);
    }
  }
  return out;
}

if (!fs.existsSync(path.join(src, "index.html"))) {
  fail(`${src} has no index.html: build the UI first (cd apps/ui && nsh package App.tsx --target web)`);
}
const rs = fs.readFileSync(uiRs, "utf8");
const csp = readCsp(rs);
const permissionsFromRs = readPermissions(rs);
const permissions = permissionsFromRs ?? DEFAULT_PERMISSIONS;

fs.rmSync(dist, { recursive: true, force: true });
const files = copyTree(src, dist).sort();
const hashed = files.filter((f) => isHashed(path.posix.basename(f)));

const security = {
  "X-Content-Type-Options": "nosniff",
  "Referrer-Policy": "no-referrer",
  "X-Frame-Options": "DENY",
  "Content-Security-Policy": csp,
  "Permissions-Policy": permissions,
};

// One rule for every file, then one per content-hashed file that swaps the cache rule. Rules
// apply in file order and `! Cache-Control` removes the value the first rule added.
const lines = [
  "# Written by deploy/cloudflare/scripts/prepare.mjs from crates/api/src/ui.rs. Do not edit.",
  "/*",
  ...Object.entries(security).map(([k, v]) => `  ${k}: ${v}`),
  "  Cache-Control: no-cache",
];
for (const f of hashed) {
  lines.push(`/${f}`, "  ! Cache-Control", "  Cache-Control: public, max-age=31536000, immutable");
}
const rules = 1 + hashed.length;
if (rules > MAX_RULES) {
  fail(`${rules} header rules, more than Cloudflare's ${MAX_RULES}: group the hashed files by pattern in prepare.mjs`);
}
for (const l of lines) if (l.length > 2000) fail("a _headers line is longer than Cloudflare's 2,000 characters");
fs.writeFileSync(path.join(dist, "_headers"), lines.join("\n") + "\n");

fs.mkdirSync(buildDir, { recursive: true });
fs.writeFileSync(
  path.join(buildDir, "headers.js"),
  "// Written by deploy/cloudflare/scripts/prepare.mjs from crates/api/src/ui.rs. Do not edit.\n" +
    `export const SECURITY_HEADERS = ${JSON.stringify(security, null, 2)};\n`,
);

console.log(
  `prepare: ${files.length} files into ${path.relative(repo, dist) || dist}, ${hashed.length} content-hashed, ` +
    `${rules} header rules; Permissions-Policy ${permissionsFromRs ? "from ui.rs" : `default (${DEFAULT_PERMISSIONS}; ui.rs has none yet)`}`,
);
