// The client-address header the Worker adds for the server's rate limits (spec 0217).
// Run: `node --test deploy/cloudflare/test/client-ip.test.mjs` (no install needed).
import assert from "node:assert/strict";
import { createHmac } from "node:crypto";
import { test } from "node:test";
import { CLIENT_IP, CLIENT_IP_SIG, setClientIp, signClientIp } from "../src/client-ip.js";

function incoming(headers) {
  return new Request("https://edge.example/auth/magic/start", { method: "POST", headers, body: "{}" });
}

function outgoing(from) {
  return new Request("https://origin.example/auth/magic/start", from);
}

test("the header is set from CF-Connecting-IP and a client's own is dropped", async () => {
  const req = incoming({ "cf-connecting-ip": "203.0.113.7", [CLIENT_IP]: "198.51.100.1", [CLIENT_IP_SIG]: "forged" });
  const out = await setClientIp(outgoing(req), req, {});
  assert.equal(out.headers.get(CLIENT_IP), "203.0.113.7");
  assert.equal(out.headers.get(CLIENT_IP_SIG), null, "no secret, no signature");
});

test("without CF-Connecting-IP nothing is set, and a client's header is still dropped", async () => {
  const req = incoming({ [CLIENT_IP]: "198.51.100.1" });
  const out = await setClientIp(outgoing(req), req, {});
  assert.equal(out.headers.get(CLIENT_IP), null);
});

test("with KO_EDGE_SECRET the address is signed as the server checks it", async () => {
  const secret = "a-test-secret-that-is-long-enough-0217";
  const req = incoming({ "cf-connecting-ip": "2001:db8::1" });
  const out = await setClientIp(outgoing(req), req, { KO_EDGE_SECRET: secret });
  const want = createHmac("sha256", secret).update("ko-client-ip:2001:db8::1").digest("base64url");
  assert.equal(out.headers.get(CLIENT_IP), "2001:db8::1");
  assert.equal(out.headers.get(CLIENT_IP_SIG), want);
  assert.equal(await signClientIp(secret, "2001:db8::1"), want);
  // The value the Rust test pins (crates/api/tests/signin_limits.rs `EDGE_VECTOR`).
  assert.equal(await signClientIp("0217-edge-secret-for-tests-only-xxxxxxxx", "203.0.113.7"), "_3nEVIpleAT6Cbzxr_J1xHRGxykykm08f5nHiampoPQ");
});

test("the method, body and other headers pass unchanged", async () => {
  const req = incoming({ "cf-connecting-ip": "203.0.113.7", authorization: "Bearer x", "content-type": "application/json" });
  const out = await setClientIp(outgoing(req), req, {});
  assert.equal(out.method, "POST");
  assert.equal(out.headers.get("authorization"), "Bearer x");
  assert.equal(await out.text(), "{}");
});
