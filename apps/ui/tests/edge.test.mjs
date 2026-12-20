// The Cloudflare edge (deploy/cloudflare, docs/DEPLOY-EDGE.md) run locally with `wrangler dev`
// (local mode: no Cloudflare account, no network) in front of the REAL server
// (`ko-server-scripted`). Between the Worker and the server sits a stand-in for Fly's proxy
// (deploy/cloudflare/test/fly-proxy-sim.mjs), which logs what reaches the origin and holds
// requests while the server is down, as Fly holds them while a stopped Machine starts.
//
//     (cd deploy/cloudflare && npm ci)      # wrangler, pinned
//     node --test --test-concurrency=1 apps/ui/tests/edge.test.mjs
//
// The app must be built first (apps/ui/.nsh/out/KnowledgeOps, or UI_OUT_DIR). The files are
// copied to a scratch directory at the start, so a rebuild during the run changes nothing here.
// EDGE_WAKE_DELAY_MS (default 4000) is how long the "stopped Machine" stays down in the last test.
import test, { before, after } from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const require = createRequire(import.meta.url);
const { chromium } = require("playwright");

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.join(here, "..", "..", "..");
const edgeDir = path.join(repo, "deploy", "cloudflare");
const builtUi = path.resolve(process.env.UI_OUT_DIR ?? path.join(here, "..", ".nsh", "out", "KnowledgeOps"));
const WAKE_DELAY = Number(process.env.EDGE_WAKE_DELAY_MS ?? 4000);
const LONG = 30000;
const UUID = "00000000-0000-4000-8000-000000000000";

const { startFlyProxySim } = await import(pathToFileURL(path.join(edgeDir, "test", "fly-proxy-sim.mjs")).href);

let exe, uiDir, backendPort, server, serverInfo = {}, sim, wrangler, edge, browser;
const timings = [];

const freePort = () =>
  new Promise((resolve, reject) => {
    const s = net.createServer();
    s.once("error", reject);
    s.listen(0, "127.0.0.1", () => {
      const { port } = s.address();
      s.close(() => resolve(port));
    });
  });

function waitForLine(child, re, what, ms = 90000) {
  return new Promise((resolve, reject) => {
    let out = "";
    const t = setTimeout(() => reject(new Error(`${what} did not start: ${out.slice(-2000)}`)), ms);
    const on = (d) => {
      out += d;
      const m = re.exec(out);
      if (m) { clearTimeout(t); resolve(m); }
    };
    child.stdout.on("data", on);
    child.stderr.on("data", on);
    child.once("exit", (c) => { clearTimeout(t); reject(new Error(`${what} exited (${c}): ${out.slice(-2000)}`)); });
  });
}

async function startServer() {
  const startedAt = Date.now();
  server = spawn(exe, [], {
    env: { ...process.env, KO_UI_DIR: uiDir, KO_BIND: `127.0.0.1:${backendPort}` },
    stdio: ["ignore", "pipe", "pipe"],
  });
  const m = await waitForLine(server, /listening on (http:\/\/127\.0\.0\.1:\d+)/, "ko-server-scripted");
  serverInfo = { origin: m[1], startMs: Date.now() - startedAt };
  server.removeAllListeners("exit");
}

async function stopServer() {
  if (!server || server.exitCode !== null) return;
  const gone = new Promise((r) => server.once("exit", r));
  server.kill("SIGKILL"); // a Machine that stops takes its process with it
  await gone;
}

before(async () => {
  assert.ok(fs.existsSync(path.join(builtUi, "index.html")), `build the UI first: ${builtUi} has no index.html`);
  const wranglerBin = path.join(edgeDir, "node_modules", ".bin", "wrangler");
  assert.ok(fs.existsSync(wranglerBin), "run `npm ci` in deploy/cloudflare first (wrangler is pinned there)");

  // A private copy of the build, for the origin and the edge alike.
  uiDir = fs.mkdtempSync(path.join(os.tmpdir(), "ko-edge-ui-"));
  fs.cpSync(builtUi, uiDir, { recursive: true });
  const prep = spawnSync(process.execPath, [path.join(edgeDir, "scripts", "prepare.mjs")], {
    env: { ...process.env, UI_OUT_DIR: uiDir }, encoding: "utf8",
  });
  assert.equal(prep.status, 0, prep.stderr);
  console.log(prep.stdout.trim());

  const build = spawnSync("cargo", ["build", "-q", "-p", "ko-api", "--example", "ko-server-scripted", "--message-format=json"], {
    cwd: repo, encoding: "utf8", maxBuffer: 1 << 26,
  });
  assert.equal(build.status, 0, build.stderr);
  exe = build.stdout.split("\n").filter((l) => l.startsWith("{"))
    .map((l) => JSON.parse(l)).find((m) => m.executable && /ko-server-scripted/.test(m.executable))?.executable;
  assert.ok(exe, "cargo did not report the example's executable");

  backendPort = await freePort();
  await startServer();
  sim = await startFlyProxySim({ backendPort });

  // wrangler dev in local mode. No proxy variables: nothing here may leave the machine, and the
  // Worker's fetch to 127.0.0.1 must not go to a proxy. No Cloudflare credentials either.
  const env = { ...process.env, WRANGLER_SEND_METRICS: "false", WRANGLER_HIDE_BANNER: "true", NO_COLOR: "1" };
  for (const k of ["HTTPS_PROXY", "HTTP_PROXY", "https_proxy", "http_proxy", "ALL_PROXY", "all_proxy", "CLOUDFLARE_API_TOKEN", "CLOUDFLARE_ACCOUNT_ID"]) delete env[k];
  const port = await freePort();
  wrangler = spawn(wranglerBin, [
    "dev", "--local", "--ip", "127.0.0.1", "--port", String(port),
    "--var", `ORIGIN:${sim.url}`, "--show-interactive-dev-session=false", "--log-level", "warn",
  ], { cwd: edgeDir, env, stdio: ["ignore", "pipe", "pipe"], detached: true });
  let wout = "";
  wrangler.stdout.on("data", (d) => (wout += d));
  wrangler.stderr.on("data", (d) => (wout += d));
  edge = `http://127.0.0.1:${port}`;
  for (let i = 0; ; i++) {
    try {
      const r = await fetch(edge + "/manifest.webmanifest");
      if (r.ok) break;
    } catch (_) { /* not up yet */ }
    if (i > 600 || wrangler.exitCode !== null) throw new Error(`wrangler dev did not start: ${wout.slice(-3000)}`);
    await new Promise((r) => setTimeout(r, 100));
  }
}, { timeout: 900000 });

/** Chromium, launched by the first test that needs it (EDGE_CHROMIUM: another executable). */
async function chrome() {
  browser ??= await chromium.launch(process.env.EDGE_CHROMIUM ? { executablePath: process.env.EDGE_CHROMIUM } : {});
  return browser;
}

after(async () => {
  await browser?.close();
  if (wrangler?.pid) { try { process.kill(-wrangler.pid, "SIGTERM"); } catch (_) { /* gone */ } }
  await sim?.close();
  server?.kill("SIGKILL");
  if (uiDir) fs.rmSync(uiDir, { recursive: true, force: true });
  if (timings.length) {
    console.log("\nwake timings (ms from the first request; the server was down for " + WAKE_DELAY + " ms):");
    console.table(timings);
  }
});

const SECURITY = {
  "x-content-type-options": "nosniff",
  "referrer-policy": "no-referrer",
  "x-frame-options": "DENY",
  "permissions-policy": "microphone=(self)",
};
function assertSecure(h, what) {
  for (const [k, v] of Object.entries(SECURITY)) assert.equal(h.get(k), v, `${what}: ${k}`);
  assert.match(h.get("content-security-policy") ?? "", /^default-src 'none';.*connect-src 'self'.*frame-ancestors 'none'$/, `${what}: CSP`);
}
const get = (base, p, init = {}) => fetch(base + p, { redirect: "manual", ...init });

test("edge_serves_the_shell_and_deep_links_without_the_origin", async () => {
  const direct = await (await get(sim.url, "/")).text();
  const since = Date.now();
  for (const p of ["/", "/index.html", `/t/${UUID}`, "/settings/members/", "/x"]) {
    for (const nav of [false, true]) {
      const headers = nav ? { "sec-fetch-mode": "navigate", "sec-fetch-dest": "document", accept: "text/html" } : {};
      const r = await get(edge, p, { headers });
      assert.equal(r.status, 200, p);
      assert.match(r.headers.get("content-type"), /^text\/html/, p);
      assert.equal(r.headers.get("cache-control"), "no-cache", p);
      assertSecure(r.headers, p);
      assert.equal(await r.text(), direct, `${p}: the edge's shell is the origin's index.html`);
    }
  }
  // A HEAD and a conditional GET of the shell.
  const head = await fetch(edge + "/", { method: "HEAD" });
  assert.equal(head.status, 200);
  const etag = (await get(edge, "/")).headers.get("etag");
  if (etag) assert.equal((await get(edge, "/", { headers: { "if-none-match": etag } })).status, 304);
  const reached = sim.log.filter((e) => e.at >= since).map((e) => `${e.method} ${e.url}`);
  assert.deepEqual(reached, [], "the shell must not touch the origin");
});

test("edge_caches_hashed_assets_like_the_origin_and_404s_missing_files", async () => {
  const html = await (await get(edge, "/")).text();
  const wasm = /"wasm":"([^"]+)"/.exec(html)[1];
  const code = /"code":"([^"]+)"/.exec(html)[1];
  const since = Date.now();
  const w = await get(edge, wasm);
  assert.equal(w.status, 200);
  assert.equal(w.headers.get("content-type"), "application/wasm");
  assert.equal(w.headers.get("cache-control"), "public, max-age=31536000, immutable");
  assertSecure(w.headers, wasm);
  assert.equal((await get(edge, code)).headers.get("cache-control"), "public, max-age=31536000, immutable");
  assert.equal((await get(edge, "/manifest.webmanifest")).headers.get("cache-control"), "no-cache");
  // Every file: the same cache rule, the same security headers, the same bytes as the origin.
  const files = [];
  const walk = (d, rel = "") => {
    for (const e of fs.readdirSync(d, { withFileTypes: true })) {
      const r = `${rel}/${e.name}`;
      if (e.isDirectory()) walk(path.join(d, e.name), r);
      else if (!/\.(br|gz)$/.test(e.name)) files.push(r);
    }
  };
  walk(uiDir);
  const types = [];
  for (const f of files) {
    const [a, b] = await Promise.all([get(edge, f), get(sim.url, f)]);
    assert.equal(a.status, 200, f);
    assert.equal(a.headers.get("cache-control"), b.headers.get("cache-control"), `${f}: cache-control`);
    assertSecure(a.headers, f);
    assert.ok(Buffer.from(await a.arrayBuffer()).equals(Buffer.from(await b.arrayBuffer())), `${f}: bytes`);
    if (a.headers.get("content-type") !== b.headers.get("content-type")) {
      types.push(`${f}: edge ${a.headers.get("content-type")}, origin ${b.headers.get("content-type")}`);
    }
  }
  if (types.length) console.log("content-type differences:\n  " + types.join("\n  "));
  const origins = sim.log.filter((e) => e.at >= since && !files.includes(e.url)).map((e) => e.url);
  assert.deepEqual(origins, [], "the edge fetched assets from the origin");
  const before = sim.log.length;
  for (const p of ["/missing.js", "/nope.0123456789.wasm", "/deep/er/thing.css"]) {
    const r = await get(edge, p, { headers: { "sec-fetch-mode": "navigate" } });
    assert.equal(r.status, 404, p);
    assert.equal(await r.text(), "not found", p);
    assertSecure(r.headers, p);
  }
  assert.equal(sim.log.length, before, "a missing file must not go to the origin");
});

test("server_paths_other_methods_and_canary_requests_reach_the_origin", async () => {
  const cases = [
    ["GET", "/healthz"],
    ["GET", "/healthz/live"],
    ["GET", "/v1/nothing?x=1&y=two"],
    ["GET", "/v1"],
    ["GET", "/v1/me"],
    ["POST", "/mcp"],
    ["GET", "/auth/config"],
    ["GET", "/scim/v2/ServiceProviderConfig"],
    ["POST", "/slack/events"],
    ["POST", "/t/anything"], // not a GET: the origin answers (405)
    ["DELETE", "/"],
  ];
  for (const [method, p] of cases) {
    const init = { method, headers: { "content-type": "application/json" }, body: method === "POST" ? "{}" : undefined };
    const since = Date.now();
    const a = await get(edge, p, init);
    const seen = sim.log.filter((e) => e.at >= since && e.method === method && e.url === p);
    assert.equal(seen.length, 1, `${method} ${p} reached the origin ${seen.length} times`);
    const b = await get(sim.url, p, init);
    assert.equal(a.status, b.status, `${method} ${p}: status`);
    assert.equal(a.headers.get("content-type"), b.headers.get("content-type"), `${method} ${p}: content-type`);
  }
  // The ko_canary cookie: the shell and deep links go to the origin, which decides.
  for (const p of ["/", `/t/${UUID}`, "/canary-only.0123456789.js"]) {
    const since = Date.now();
    const r = await get(edge, p, { headers: { cookie: "theme=dark; ko_canary=abcdefgh12" } });
    await r.arrayBuffer();
    // GET only: the last case above (DELETE /, sent to the origin directly too) can land in the
    // same millisecond as `since`, and the origin's log does not tell them apart otherwise.
    const got = sim.log.filter((e) => e.at >= since && e.method === "GET" && e.url.split("?")[0] === p);
    assert.equal(got.length, 1, `${p} with ko_canary must reach the origin`);
  }
  // A file the edge has is served by the edge even with the cookie (no Worker runs for it):
  // its name is content-hashed, so a canary bundle's file of that name has the same bytes.
  const html = await (await get(edge, "/")).text();
  const wasm = /"wasm":"([^"]+)"/.exec(html)[1];
  const since = Date.now();
  await (await get(edge, wasm, { headers: { cookie: "ko_canary=abcdefgh12" } })).arrayBuffer();
  assert.equal(sim.seen(wasm, since).length, 0);
});

test("authorization_cookies_and_redirects_pass_through_unchanged", async () => {
  const auth = { authorization: "Bearer ann-token" };
  const [a, b] = await Promise.all([get(edge, "/v1/me", { headers: auth }), get(sim.url, "/v1/me", { headers: auth })]);
  assert.equal(a.status, 200);
  assert.deepEqual(await a.json(), await b.json());
  assert.equal((await get(edge, "/v1/me")).status, 401);
  assert.equal((await get(edge, "/v1/me", { headers: { authorization: "Bearer wrong" } })).status, 401);

  // /auth/login: a 302 to the identity provider with Set-Cookie, given back, not followed.
  const login = await get(edge, "/auth/login");
  assert.equal(login.status, 302);
  const to = new URL(login.headers.get("location"));
  assert.equal(to.pathname, "/authorize");
  const setCookie = login.headers.getSetCookie();
  assert.equal(setCookie.length, 1);
  assert.match(setCookie[0], /^ko_login=[^;]+; HttpOnly; SameSite=Lax; Path=\/auth; Max-Age=600$/);
  // The identity provider sends the browser back to the server's PUBLIC URL (here: the origin),
  // not to the edge: KO_PUBLIC_URL decides where a sign-in lands.
  const back = new URL(to.searchParams.get("redirect_uri"));
  assert.equal(back.origin, serverInfo.origin);

  // Finish the sign-in through the edge anyway: the session cookie comes back through it.
  const idp = await fetch(to, { redirect: "manual" });
  assert.ok([302, 303].includes(idp.status), `the fake identity provider did not redirect: ${idp.status}`);
  const cb = new URL(idp.headers.get("location"));
  const cookie = setCookie[0].split(";")[0];
  const done = await get(edge, cb.pathname + cb.search, { headers: { cookie } });
  assert.equal(done.status, 302, `callback: ${done.status} ${await done.text()}`);
  const session = done.headers.getSetCookie().find((c) => c.startsWith("ko_session="));
  assert.ok(session, "no session cookie through the edge");
  const sc = session.split(";")[0];
  assert.equal((await get(edge, "/v1/me", { headers: { cookie: sc } })).status, 200);

  // A state-changing cookie request is checked against the public URL (CSRF): from the edge's
  // own address it is refused unless KO_APP_URL names the edge, which the deploy sets
  // (docs/DEPLOY-EDGE.md; crates/api/tests/magic_links.rs checks KO_APP_URL itself).
  const csrf = { cookie: sc, "x-requested-with": "ko" };
  const refused = await get(edge, "/auth/logout", { method: "POST", headers: { ...csrf, origin: edge } });
  assert.equal(refused.status, 403);
  assert.equal((await refused.json()).code, "csrf");
  const ok = await get(edge, "/auth/logout", { method: "POST", headers: { ...csrf, origin: serverInfo.origin } });
  assert.ok(ok.status < 400, `logout with the public origin: ${ok.status}`);
});

test("a_streamed_response_streams_through_the_edge", async () => {
  // The stand-in origin writes five chunks 300 ms apart.
  const t0 = Date.now();
  const r = await get(edge, "/v1/edge-probe/stream");
  assert.equal(r.headers.get("content-type"), "text/event-stream");
  const arrivals = [];
  const reader = r.body.getReader();
  const dec = new TextDecoder();
  let text = "";
  for (;;) {
    const { value, done } = await reader.read();
    if (done) break;
    text += dec.decode(value, { stream: true });
    arrivals.push(Date.now() - t0);
  }
  assert.equal(text, [0, 1, 2, 3, 4].map((i) => `data: ${i}\n\n`).join(""));
  assert.ok(arrivals[0] < 800, `first chunk after ${arrivals[0]} ms: buffered`);
  assert.ok(arrivals.at(-1) - arrivals[0] >= 900, `chunks arrived together (${arrivals.join(", ")} ms): buffered`);
  console.log(`stream probe chunk arrivals through the edge: ${arrivals.join(", ")} ms`);

  // The real answer stream: the same events through the edge as directly.
  const events = async (base) => {
    const res = await get(base, "/v1/ask", {
      method: "POST",
      headers: { authorization: "Bearer ann-token", "content-type": "application/json", "x-requested-with": "ko" },
      body: JSON.stringify({ question: "When does Acme renew?" }),
    });
    assert.equal(res.headers.get("content-type"), "text/event-stream");
    return (await res.text()).split("\n").filter((l) => l.startsWith("event: ")).join(",");
  };
  const [viaEdge, direct] = [await events(edge), await events(sim.url)];
  assert.match(viaEdge, /^event: ack,.*event: answer$/);
  assert.equal(viaEdge, direct);
});

test("the_ui_loads_through_the_edge_and_signs_in", async () => {
  const ctx = await (await chrome()).newContext({ viewport: { width: 1280, height: 800 } });
  const page = await ctx.newPage();
  page.setDefaultTimeout(LONG);
  const problems = [];
  page.on("console", (m) => { if (/content security policy|permissions policy/i.test(m.text())) problems.push(m.text()); });
  page.on("pageerror", (e) => problems.push(String(e)));
  const since = Date.now();
  // A deep link loads the app from the edge (here: its sign-in screen).
  await page.goto(edge + `/t/${UUID}`);
  await page.locator('input[aria-label="Dev token"]').waitFor({ state: "visible" });
  await page.goto(edge + "/");
  await page.locator('input[aria-label="Dev token"]').fill("ann-token");
  await page.getByRole("button", { name: "Sign in" }).click();
  await page.getByText("What would you like to know, Ann?").first().waitFor({ state: "visible" });
  await page.locator('textarea[aria-label="Question"], input[aria-label="Question"]').fill("When does Acme renew?");
  await page.keyboard.press("Enter");
  await page.getByText("Acme renews every January.").first().waitFor({ state: "visible" });
  await ctx.close();
  assert.deepEqual(problems, []);
  const requests = sim.log.filter((e) => e.at >= since);
  const reached = [...new Set(requests.map((e) => e.url.split("?")[0].replace(/[0-9a-f-]{36}/g, ":id")))];
  for (const u of reached) assert.match(u, /^\/(v1|auth)(\/|$)/, `the page fetched ${u} from the origin`);
  console.log(`two page loads, a sign-in and a question: ${requests.length} requests to the origin (${reached.join(" ")})`);
});

async function wake(label, base) {
  await stopServer();
  const ctx = await (await chrome()).newContext({ viewport: { width: 1280, height: 800 } });
  const page = await ctx.newPage();
  page.setDefaultTimeout(WAKE_DELAY + 60000);
  let firstApi = null, html = null;
  const t0 = Date.now();
  page.on("response", (r) => {
    const u = new URL(r.url());
    if (u.pathname === "/" && html === null) html = Date.now() - t0;
    if (/^\/(v1|auth)\//.test(u.pathname) && firstApi === null) firstApi = Date.now() - t0;
  });
  const restart = new Promise((resolve, reject) => setTimeout(() => startServer().then(resolve, reject), WAKE_DELAY));
  await page.goto(base + "/", { waitUntil: "load" });
  const loaded = Date.now() - t0;
  await page.locator('input[aria-label="Dev token"]').waitFor({ state: "visible" });
  const signInShown = Date.now() - t0;
  await restart;
  await page.locator('input[aria-label="Dev token"]').fill("ann-token");
  await page.getByRole("button", { name: "Sign in" }).click();
  await page.getByText("What would you like to know, Ann?").first().waitFor({ state: "visible" });
  const signedIn = Date.now() - t0;
  await ctx.close();
  const row = { path: label, "index.html": html, "page loaded": loaded, "first API answer": firstApi, "sign-in shown": signInShown, "signed in": signedIn, "server start": serverInfo.startMs };
  timings.push(row);
  return row;
}

test("a_sleeping_origin_through_the_edge_and_directly", { timeout: 600000 }, async () => {
  const viaEdge = await wake("through the Worker", edge);
  const direct = await wake("directly (Fly proxy only)", sim.url);
  // Through the edge the app's files come at once; directly they wait for the Machine.
  assert.ok(viaEdge["page loaded"] < WAKE_DELAY, `through the edge the page loaded after ${viaEdge["page loaded"]} ms`);
  assert.ok(direct["index.html"] >= WAKE_DELAY, `directly index.html came after ${direct["index.html"]} ms`);
  // The API waits for the server either way.
  assert.ok(viaEdge["first API answer"] >= WAKE_DELAY);
  assert.ok(direct["first API answer"] >= WAKE_DELAY);
});
