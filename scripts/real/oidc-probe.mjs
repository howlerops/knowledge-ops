// Reads what Dex really sends (spec 0079): the discovery document, and the header and claims
// of an ID token from a hand-driven authorization-code flow with PKCE. Prints; asserts a few
// facts the server relies on. The token itself is never printed in full.
//   node scripts/real/oidc-probe.mjs http://localhost:39100/dex
import crypto from "node:crypto";
import assert from "node:assert/strict";

const issuer = process.argv[2] ?? "http://localhost:39100/dex";
const redirect = "http://localhost:39101/auth/callback";
const b64u = (b) => Buffer.from(b).toString("base64url");
const jar = new Map();
async function get(url, init = {}) {
  const cookie = [...jar].map(([k, v]) => `${k}=${v}`).join("; ");
  const r = await fetch(url, { redirect: "manual", ...init, headers: { ...(cookie ? { cookie } : {}), ...(init.headers ?? {}) } });
  for (const c of r.headers.getSetCookie?.() ?? []) { const [kv] = c.split(";"); const i = kv.indexOf("="); jar.set(kv.slice(0, i), kv.slice(i + 1)); }
  return r;
}

const disc = await (await fetch(`${issuer}/.well-known/openid-configuration`)).json();
console.log("discovery.issuer:", disc.issuer);
for (const k of ["authorization_endpoint", "token_endpoint", "jwks_uri", "userinfo_endpoint"]) console.log(`discovery.${k}:`, disc[k]);
for (const k of ["id_token_signing_alg_values_supported", "code_challenge_methods_supported", "token_endpoint_auth_methods_supported", "response_types_supported", "scopes_supported", "claims_supported"]) console.log(`discovery.${k}:`, JSON.stringify(disc[k]));
console.log("discovery.end_session_endpoint:", disc.end_session_endpoint ?? "(absent)");

const jwks = await (await fetch(disc.jwks_uri)).json();
console.log("jwks:", JSON.stringify(jwks.keys.map((k) => ({ kty: k.kty, alg: k.alg, use: k.use, kid: k.kid }))));

const verifier = b64u(crypto.randomBytes(32));
const challenge = b64u(crypto.createHash("sha256").update(verifier).digest());
const nonce = b64u(crypto.randomBytes(16));
const state = b64u(crypto.randomBytes(16));
const auth = new URL(disc.authorization_endpoint);
for (const [k, v] of Object.entries({ response_type: "code", client_id: "knowledge-ops", redirect_uri: redirect, scope: "openid email profile", state, nonce, code_challenge: challenge, code_challenge_method: "S256" })) auth.searchParams.set(k, v);
let r = await get(auth);
while (r.status >= 300 && r.status < 400) r = await get(new URL(r.headers.get("location"), auth));
assert.equal(r.status, 200);
const html = await r.text();
const action = /<form[^>]*action="([^"]+)"/.exec(html)?.[1].replaceAll("&amp;", "&");
assert.ok(action, "no login form");
console.log("login form fields:", [...html.matchAll(/<input[^>]*name="([^"]+)"/g)].map((m) => m[1]).join(","));
r = await get(new URL(action, auth), { method: "POST", headers: { "content-type": "application/x-www-form-urlencoded" }, body: new URLSearchParams({ login: "test@example.com", password: "password" }) });
let loc;
while (r.status >= 300 && r.status < 400) {
  loc = new URL(r.headers.get("location"), auth);
  if (loc.href.startsWith(redirect)) break;
  r = await get(loc);
}
assert.ok(loc?.href.startsWith(redirect), "Dex did not redirect to the registered URI");
console.log("callback query keys:", [...loc.searchParams.keys()].join(","));
assert.equal(loc.searchParams.get("state"), state);
const tokenReq = (v) => fetch(disc.token_endpoint, { method: "POST", headers: { "content-type": "application/x-www-form-urlencoded" }, body: new URLSearchParams({ grant_type: "authorization_code", code: loc.searchParams.get("code"), redirect_uri: redirect, client_id: "knowledge-ops", client_secret: "local-only-client-secret", code_verifier: v }) });
const wrong = await tokenReq(b64u(crypto.randomBytes(32)));
console.log("token request with a wrong PKCE verifier:", wrong.status, (await wrong.text()).slice(0, 120));
const tok = await tokenReq(verifier);
const body = await tok.json();
console.log("token response status:", tok.status, "keys:", Object.keys(body).join(","), "token_type:", body.token_type, "expires_in:", body.expires_in);
const [h, p] = body.id_token.split(".");
const header = JSON.parse(Buffer.from(h, "base64url"));
const claims = JSON.parse(Buffer.from(p, "base64url"));
console.log("id_token length:", body.id_token.length, "(not printed)");
console.log("id_token header:", JSON.stringify(header));
console.log("id_token claims:", JSON.stringify({ ...claims, at_hash: claims.at_hash ? "<present>" : undefined, nonce: claims.nonce === nonce ? "<equals the nonce sent>" : claims.nonce }));
console.log("lifetime exp-iat (s):", claims.exp - claims.iat, " aud type:", typeof claims.aud, " azp:", claims.azp ?? "(absent)");
assert.equal(claims.iss, issuer);
assert.equal(claims.aud, "knowledge-ops");
assert.equal(claims.nonce, nonce);
assert.equal(claims.email, "test@example.com");
assert.equal(claims.email_verified, true);
assert.equal(header.alg, "RS256");
assert.ok(jwks.keys.some((k) => k.kid === header.kid));
console.log("probe: ok");
