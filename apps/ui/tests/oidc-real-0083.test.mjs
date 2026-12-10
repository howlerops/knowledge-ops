// Spec 0083: what spec 0079 left out, in a real browser against a real Dex over https.
//   1. the https issuer: the browser refuses Dex without the pinned test certificate;
//   2. a first sign-in creates a person; a deactivated person is refused;
//   3. Dex restarted (new signing keys) while the server keeps running;
//   4. a session across a server restart, with and without KO_DATABASE_URL.
// `scripts/real/oidc.sh` starts everything, sets the environment and prints the result per
// item; run it, not this file alone. Observations go to $OIDC_RESULTS through
// scripts/real/oidc-report.mjs. Screenshots go to OIDC_SHOTS only.
import test, { before, after } from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { execFileSync } from "node:child_process";
import path from "node:path";
import os from "node:os";

const require = createRequire(import.meta.url);
const { chromium } = require("playwright");

const origin = process.env.OIDC_ORIGIN;
const dex = process.env.DEX_ORIGIN;
const ctl = process.env.OIDC_CTL;
const shots = process.env.OIDC_SHOTS ?? os.tmpdir();
assert.ok(origin && dex && ctl, "OIDC_ORIGIN, DEX_ORIGIN and OIDC_CTL are required: run scripts/real/oidc.sh");
const reportJs = path.join(path.dirname(ctl), "oidc-report.mjs");
const chromiumArgs = (process.env.OIDC_CHROMIUM_ARGS ?? "").split(" ").filter(Boolean);
const LONG = 20000;
const PASSWORD = "password";
const JWKS_MIN_REFRESH_S = 30; // crates/auth/src/oidc.rs: with_jwks_min_refresh default

let browser;
const contexts = [];
const note = (item, text) => { console.log(`  note ${item}: ${text}`); execFileSync("node", [reportJs, "record", String(item), "note", text]); };
const passed = (item, text) => { console.log(`  passed ${item}: ${text}`); execFileSync("node", [reportJs, "record", String(item), "passed", text]); };
const failed = (item, text) => execFileSync("node", [reportJs, "record", String(item), "failed", text.slice(0, 600)]);
const control = (...args) => execFileSync(ctl, args, { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"], timeout: 120000 }).trim();
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
/** Runs one item's steps; a failed assertion is recorded against the item, then rethrown. */
async function item(n, fn) {
  try { await fn(); } catch (e) { failed(n, String(e?.message ?? e).split("\n").slice(0, 6).join(" | ")); throw e; }
}

before(async () => { browser = await chromium.launch({ args: chromiumArgs }); }, { timeout: 60000 });
after(async () => { for (const c of contexts) await c.close().catch(() => {}); await browser?.close(); });

/** Signs in through Dex in a fresh browser context. Returns where the callback ended. */
async function signIn(email, password = PASSWORD) {
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 } });
  contexts.push(ctx);
  const page = await ctx.newPage();
  page.setDefaultTimeout(LONG);
  await page.goto(origin + "/");
  const providerButton = page.getByRole("button", { name: "Continue with Dex", exact: true });
  await providerButton.waitFor({ state: "visible" });
  const popup = ctx.waitForEvent("page");
  await providerButton.click();
  const tab = await popup;
  tab.setDefaultTimeout(LONG);
  await tab.waitForURL((u) => u.origin === dex, { timeout: LONG });
  await tab.locator('input[name="login"]').fill(email);
  await tab.locator('input[name="password"]').fill(password);
  await tab.locator('button[type="submit"], input[type="submit"]').first().click();
  await tab.waitForURL((u) => u.origin === origin, { timeout: LONG });
  const url = new URL(tab.url());
  const cookie = (await ctx.cookies(origin)).find((c) => c.name === "ko_session");
  return { ctx, page, tab, url, refusal: url.searchParams.get("signin_error"), cookie: cookie?.value };
}
const asCookie = (value, path = "/v1/me") => fetch(origin + path, { headers: { cookie: `ko_session=${value}` } });
/** A state-changing or reading call made by the page itself, with its cookie. */
const api = (tab, method, url, body) => tab.evaluate(async ([m, u, b]) => {
  const r = await fetch(u, { method: m, headers: { "x-requested-with": "ko", ...(b ? { "content-type": "application/json" } : {}) }, body: b ? JSON.stringify(b) : undefined });
  const text = await r.text();
  let json; try { json = JSON.parse(text); } catch { json = undefined; }
  return { status: r.status, json, text };
}, [method, url, body]);

test("item 1: the browser refuses Dex's private certificate unless it is pinned", async () => {
  await item(1, async () => {
    const strict = await chromium.launch(); // no pinned certificate
    try {
      const pg = await (await strict.newContext()).newPage();
      const err = await pg.goto(dex + "/dex/.well-known/openid-configuration").then(() => "loaded", (e) => String(e.message).split("\n")[0]);
      assert.match(err, /ERR_CERT_AUTHORITY_INVALID|ERR_CERT_/, `a browser without the pin should refuse Dex: ${err}`);
      note(1, `a Chromium without the pin refuses ${dex}: ${err.replace(/^page\.goto: /, "")}`);
    } finally { await strict.close(); }
    const pg = await (await browser.newContext()).newPage();
    const ok = await pg.goto(dex + "/dex/.well-known/openid-configuration");
    assert.equal(ok?.status(), 200);
    const disc = await ok.json();
    assert.ok(disc.issuer.startsWith("https://"), disc.issuer);
    passed(1, `the test browser trusts only the SPKI hash of Dex's own certificate (--ignore-certificate-errors-spki-list), not a blanket ignoreHTTPSErrors; issuer ${disc.issuer}`);
  });
});

test("item 2: a first sign-in creates a person, an administrator deactivates them, the next sign-in is refused", async () => {
  await item(2, async () => {
    const admin = await signIn("test@example.com");
    assert.equal(admin.refusal, null, `the bootstrap admin was refused: ${admin.url}`);
    const settings0 = await api(admin.tab, "GET", "/v1/settings/scim");
    assert.equal(settings0.json?.auto_provision, true, `a workspace with no SCIM token should auto-provision: ${settings0.text}`);
    const before = (await api(admin.tab, "GET", "/v1/people")).json.people.map((p) => p.display_name);
    assert.ok(!before.includes("Nina Newcomer"), "the newcomer already exists");

    // The first sign-in of a person who does not exist in the workspace.
    const nina = await signIn("newcomer@example.com");
    assert.equal(nina.refusal, null, `the first sign-in was refused (${nina.refusal}): crates/auth/src/signin.rs creates the person when the workspace auto-provisions`);
    await nina.tab.getByText(/What would you like to know, Nina/).first().waitFor({ state: "visible" });
    await nina.tab.screenshot({ path: path.join(shots, "oidc-real-0083-first-sign-in.png") });
    const me = await api(nina.tab, "GET", "/v1/me");
    assert.equal(me.status, 200, me.text);
    note(2, `first sign-in of newcomer@example.com: signed in, person created with display_name "${me.json.display_name}", roles ${JSON.stringify(me.json.roles)}, tenant ${me.json.tenant?.slug}`);
    assert.equal(me.json.display_name, "Nina Newcomer", "display name should be the ID token's name claim (signin.rs)");
    assert.deepEqual(me.json.roles, ["member"], "an auto-provisioned person is a member (signin.rs)");
    assert.equal(me.json.tenant.slug, "dev", "the person joins the tenant registered for the email domain");
    const people = (await api(admin.tab, "GET", "/v1/people")).json.people;
    const created = people.find((p) => p.display_name === "Nina Newcomer");
    assert.ok(created, "the new person is not in the workspace's people list");
    note(2, `the administrator sees the new person in /v1/people (id ${created.id})`);

    // Deactivation by an administrator through the API. SCIM is the only deactivation
    // endpoint (PATCH /scim/v2/Users/{id}); it needs the per-tenant SCIM token, which the
    // administrator issues over the session. Issuing it turns auto-provisioning off.
    const issued = await api(admin.tab, "PUT", "/v1/settings/scim/token");
    assert.equal(issued.status, 200, issued.text);
    const bearer = { authorization: `Bearer ${issued.json.token}` };
    const settings1 = await api(admin.tab, "GET", "/v1/settings/scim");
    note(2, `after the administrator issues a SCIM token: auto_provision=${settings1.json?.auto_provision} (was true)`);
    assert.equal(settings1.json?.auto_provision, false);
    const found = await (await fetch(`${origin}/scim/v2/Users?filter=${encodeURIComponent('userName eq "newcomer@example.com"')}`, { headers: bearer })).json();
    assert.equal(found.totalResults, 1, JSON.stringify(found).slice(0, 300));
    const scimId = found.Resources[0].id;
    assert.equal(found.Resources[0].active, true);
    assert.equal(found.Resources[0].displayName ?? found.Resources[0].name?.formatted, "Nina Newcomer");
    assert.equal((await asCookie(nina.cookie)).status, 200, "the newcomer's session should work before deactivation");
    const patch = await fetch(`${origin}/scim/v2/Users/${scimId}`, {
      method: "PATCH", headers: { ...bearer, "content-type": "application/scim+json" },
      body: JSON.stringify({ schemas: ["urn:ietf:params:scim:api:messages:2.0:PatchOp"], Operations: [{ op: "replace", path: "active", value: false }] }),
    });
    const patched = await patch.json();
    assert.equal(patch.status, 200, JSON.stringify(patched).slice(0, 300));
    assert.equal(patched.active, false);
    const gone = await asCookie(nina.cookie);
    note(2, `after deactivation the newcomer's existing session: HTTP ${gone.status} (scim.rs revokes the sessions of a deactivated person)`);
    assert.equal(gone.status, 401, "a deactivated person's session should be revoked");

    const again = await signIn("newcomer@example.com");
    note(2, `next sign-in of the deactivated person: ${again.url.pathname}${again.url.search}`);
    assert.equal(again.refusal, "deactivated");
    await again.tab.getByText("Your account in this workspace has been deactivated.").first().waitFor({ state: "visible" });
    assert.equal(again.cookie, undefined, "a session was opened for a deactivated person");
    await again.tab.screenshot({ path: path.join(shots, "oidc-real-0083-deactivated.png") });

    // With SCIM on, a person the workspace has never seen is not created.
    const ghost = await signIn("ghost@example.com");
    note(2, `with a SCIM token set, a first sign-in of ghost@example.com: ${ghost.url.pathname}${ghost.url.search}`);
    assert.equal(ghost.refusal, "not_provisioned");
    await ghost.tab.getByText("Your administrator has not added you to this workspace yet. Ask them to add you.").first().waitFor({ state: "visible" });
    assert.equal(ghost.cookie, undefined);
    passed(2, "auto-provisioned as member named from the name claim; deactivation revoked the session and the next sign-in was refused with `deactivated`; with a SCIM token an unknown person is refused with `not_provisioned` (matches crates/auth/src/signin.rs; DEPLOY.md says only that SCIM turns auto-provisioning off)");
  });
});

test("item 3: Dex restarted with new signing keys while the server keeps running", async () => {
  await item(3, async () => {
    // A known starting point: a fresh server process has no cached keys; the first sign-in
    // fetches them. Then wait out the server's minimum refresh interval.
    control("server-switch", "nodb");
    const kidsBefore = control("dex-kids");
    const first = await signIn("test@example.com");
    assert.equal(first.refusal, null, first.url.href);
    const fetchedAt = Date.now();
    assert.equal((await asCookie(first.cookie)).status, 200);
    const wait = JWKS_MIN_REFRESH_S * 1000 + 3000 - (Date.now() - fetchedAt);
    note(3, `server restarted, first sign-in fetched Dex's keys (kid ${kidsBefore}); waiting ${Math.ceil(wait / 1000)} s so a refresh is allowed`);
    await sleep(Math.max(0, wait));

    control("dex-restart");
    const kidsAfter = control("dex-kids");
    assert.notEqual(kidsAfter, kidsBefore, "Dex memory storage should make new signing keys");
    note(3, `Dex restarted: signing key kid ${kidsBefore} -> ${kidsAfter}; the server was not restarted`);
    const second = await signIn("test@example.com");
    assert.equal(second.refusal, null, `sign-in after the key rotation was refused (${second.refusal}): the server should refetch keys for an unknown kid`);
    await second.tab.getByText(/What would you like to know, Test/).first().waitFor({ state: "visible" });
    const refreshedAt = Date.now();
    note(3, `sign-in after the restart succeeded: the server refetched the keys for the unknown kid`);
    const oldSession = await asCookie(first.cookie);
    note(3, `the session made before the Dex restart: HTTP ${oldSession.status} (sessions are the server's own, not tied to Dex's keys)`);
    assert.equal(oldSession.status, 200, "the pre-restart session should keep working");
    assert.equal((await asCookie(second.cookie)).status, 200);

    // The refetch is rate limited (30 s between fetches, crates/auth/src/oidc.rs): a second
    // rotation inside that window cannot be followed until the window has passed.
    control("dex-restart");
    const third = await signIn("test@example.com");
    const elapsed = ((Date.now() - refreshedAt) / 1000).toFixed(1);
    note(3, `a second Dex restart, sign-in ${elapsed} s after the last key fetch: ${third.refusal ? "refused with " + third.refusal : "succeeded"}`);
    if (Date.now() - refreshedAt < JWKS_MIN_REFRESH_S * 1000 - 2000) {
      assert.equal(third.refusal, "token_invalid", "inside the refresh window an unknown kid should be refused (oidc.rs key_for), not served");
      await third.tab.getByText("Your identity provider's answer could not be verified. Try again, or ask your administrator.").first().waitFor({ state: "visible" });
      const rest = JWKS_MIN_REFRESH_S * 1000 + 3000 - (Date.now() - refreshedAt);
      await sleep(Math.max(0, rest));
      const fourth = await signIn("test@example.com");
      assert.equal(fourth.refusal, null, `after the window the sign-in should work again: ${fourth.url.href}`);
      note(3, "retried after the 30 s window: signed in; so a rotation is followed once the window passes (a person who signs in inside it sees a readable `token_invalid` message and can retry)");
    }
    passed(3, "a signing key the server has not seen is fetched on demand (unknown kid), sign-in succeeds, and the session from before keeps working");
  });
});

test("item 4: a session across a server restart, without and with KO_DATABASE_URL", async () => {
  await item(4, async () => {
    // Without a database: memory sessions.
    control("server-switch", "nodb");
    const a = await signIn("test@example.com");
    assert.equal(a.refusal, null, a.url.href);
    assert.equal((await asCookie(a.cookie)).status, 200);
    control("server-restart");
    const aAfter = await asCookie(a.cookie);
    note(4, `KO_DATABASE_URL unset: the session after a server restart: HTTP ${aAfter.status}`);
    assert.equal(aAfter.status, 401, "memory sessions should not survive a restart");
    // The browser, with the cookie it still holds, is back at the sign-in page.
    await a.page.goto(origin + "/");
    await a.page.getByRole("button", { name: "Continue with Dex", exact: true }).waitFor({ state: "visible" });

    // With a database: sessions in Postgres.
    control("server-switch", "db");
    const b = await signIn("test@example.com");
    assert.equal(b.refusal, null, b.url.href);
    const me1 = await asCookie(b.cookie);
    const me1Text = await me1.text();
    assert.equal(me1.status, 200, me1Text);
    const who = JSON.parse(me1Text);
    control("server-restart");
    const bAfter = await asCookie(b.cookie);
    const bText = await bAfter.text();
    note(4, `KO_DATABASE_URL set: the session after a server restart: HTTP ${bAfter.status} ${bAfter.status === 200 ? "" : bText.slice(0, 200)}`);
    assert.equal(bAfter.status, 200, `the session did not survive a restart with KO_DATABASE_URL set: ${bText.slice(0, 300)}`);
    const whoAfter = JSON.parse(bText);
    assert.equal(whoAfter.display_name, who.display_name);
    await b.page.goto(origin + "/");
    await b.page.getByRole("button", { name: /^Account menu for/ }).waitFor({ state: "visible" });
    passed(4, "without KO_DATABASE_URL the session is gone after a restart (401); with it the same cookie still works and the page stays signed in");
  });
});
