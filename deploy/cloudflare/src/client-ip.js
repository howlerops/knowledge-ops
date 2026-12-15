// The client's address for the server's rate limits (spec 0217, docs/DEPLOY-SIGNIN-LIMITS.md).
//
// Behind this Worker, every request reaches Fly from a Cloudflare address, so the server would
// count everyone as one client. The Worker tells it who the client is: `X-KO-Client-IP` from
// Cloudflare's own `CF-Connecting-IP` (a client cannot set that one; Cloudflare does). Any
// `X-KO-Client-IP` or `X-KO-Client-IP-Sig` the client sent is dropped first.
//
// The server trusts the header when the request provably came through here: without a shared
// secret, because Fly saw it come from a Cloudflare address; with the Worker secret
// `KO_EDGE_SECRET` (the same value as the server's), because `X-KO-Client-IP-Sig` is the
// HMAC-SHA256 of `ko-client-ip:<address>` under it, base64url without padding
// (crates/api/src/signin.rs `edge_signature`).

export const CLIENT_IP = "x-ko-client-ip";
export const CLIENT_IP_SIG = "x-ko-client-ip-sig";

function base64url(bytes) {
  let s = "";
  for (const b of new Uint8Array(bytes)) s += String.fromCharCode(b);
  return btoa(s).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

/** base64url(HMAC-SHA256(secret, "ko-client-ip:" + ip)). */
export async function signClientIp(secret, ip) {
  const enc = new TextEncoder();
  const key = await crypto.subtle.importKey("raw", enc.encode(secret), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  return base64url(await crypto.subtle.sign("HMAC", key, enc.encode(`ko-client-ip:${ip}`)));
}

/**
 * Sets the client headers on `outgoing` (a Request whose headers may be changed) from the
 * incoming request's `CF-Connecting-IP`. Without that header (not on Cloudflare) none is set.
 */
export async function setClientIp(outgoing, incoming, env) {
  outgoing.headers.delete(CLIENT_IP);
  outgoing.headers.delete(CLIENT_IP_SIG);
  const ip = (incoming.headers.get("cf-connecting-ip") ?? "").trim();
  if (ip === "" || ip.length > 64) return outgoing;
  outgoing.headers.set(CLIENT_IP, ip);
  const secret = env?.KO_EDGE_SECRET;
  if (typeof secret === "string" && secret.trim() !== "") {
    outgoing.headers.set(CLIENT_IP_SIG, await signClientIp(secret.trim(), ip));
  }
  return outgoing;
}
