// The edge in front of ko-server (docs/DEPLOY-EDGE.md).
//
// Cloudflare serves the built web UI as static assets; this Worker runs only for the requests
// that wrangler.jsonc sends to it first (the server's paths, `/` and `/index.html`) and for
// requests that match no asset (deep links such as `/t/<id>`, missing files, a canary bundle's
// own files: not_found_handling is "none" for that reason). A file the edge has is served
// without running this code at all, so its headers come from dist/_headers.
//
// What this Worker does:
// - the server's paths (`is_api_path` in crates/api/src/ui.rs, plus `/slack`), every method but
//   GET and HEAD, and every request that carries the `ko_canary` cookie go to ORIGIN unchanged:
//   method, path, query, headers (Authorization, Cookie, Origin, X-Requested-With...) and body
//   pass through, the response (status, Set-Cookie, Location, a streamed body) comes back as the
//   origin sent it, and redirects are not followed. Only the Host changes, to ORIGIN's, and the
//   client's address is added as X-KO-Client-IP (./client-ip.js).
// - any other GET or HEAD is the app: a path whose last segment has a dot is a missing file
//   (404, as ui.rs answers it), anything else gets index.html with the UI's security headers and
//   `Cache-Control: no-cache`, so a new build is picked up at once.
import { SECURITY_HEADERS } from "../build/headers.js";
import { setClientIp } from "./client-ip.js";

/** The paths that belong to the server (crates/api/src/ui.rs `is_api_path`, and Slack's routes). */
const SERVER_PREFIXES = ["/healthz", "/mcp", "/v1", "/auth", "/scim", "/slack"];

function isServerPath(path) {
  return SERVER_PREFIXES.some((p) => path === p || path.startsWith(p + "/"));
}

/** True when any Cookie header names `ko_canary`, whatever its value: only the origin can check it. */
function hasCanaryCookie(headers) {
  const raw = headers.get("cookie");
  if (!raw) return false;
  return raw.split(";").some((pair) => pair.trim().split("=", 1)[0].trim() === "ko_canary");
}

function looksLikeFile(path) {
  const last = path.split("/").filter((s) => s !== "").pop() ?? "";
  return last.includes(".");
}

function secured(response, cacheControl) {
  const r = new Response(response.body, response);
  for (const [k, v] of Object.entries(SECURITY_HEADERS)) r.headers.set(k, v);
  if (cacheControl) r.headers.set("Cache-Control", cacheControl);
  return r;
}

function notFound() {
  return secured(new Response("not found", { status: 404, headers: { "Content-Type": "text/plain; charset=utf-8" } }));
}

async function toOrigin(request, env) {
  const origin = new URL(env.ORIGIN);
  const incoming = new URL(request.url);
  const target = new URL(incoming.pathname + incoming.search, origin);
  // A Request built from the incoming one keeps its method, headers and (streamed) body; the
  // Host comes from the target URL. `manual`: a 302 from /auth/* goes back to the browser.
  // `no-store`: the edge never keeps an origin answer in Cloudflare's cache (whose default
  // would cache a GET of a static-looking name, such as a canary bundle's file), so what a
  // person gets from the server is decided by the server on every request.
  // The client's address goes with it (spec 0217, ./client-ip.js), so the server's sign-in
  // limits count each person, not Cloudflare.
  const outgoing = await setClientIp(new Request(target, request), request, env);
  return fetch(outgoing, { redirect: "manual", cache: "no-store" });
}

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    const method = request.method;
    if (isServerPath(url.pathname) || (method !== "GET" && method !== "HEAD") || hasCanaryCookie(request.headers)) {
      return toOrigin(request, env);
    }
    if (looksLikeFile(url.pathname) && url.pathname !== "/index.html") {
      // No asset by that name (else the edge had served it without this code).
      return notFound();
    }
    // `/`, `/index.html` or a deep link: the app's shell, which is `/` (index.html) of the assets.
    const shell = await env.ASSETS.fetch(new Request(new URL("/", url), { method, headers: request.headers }));
    if (!shell.ok && shell.status !== 304) return notFound();
    return secured(shell, "no-cache");
  },
};
