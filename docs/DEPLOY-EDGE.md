# The web UI on Cloudflare's edge

The web UI is a set of static files. With this deploy, a Cloudflare Worker serves those files
from Cloudflare's edge, and only the server on Fly scales to zero. The Worker runs on its
default address, `https://knowledge-ops.<account subdomain>.workers.dev`. There is no custom
domain, route or DNS change.

The browser still sees one origin. Every server path goes through the Worker to the Fly app
(`https://knowledge-ops.fly.dev`). The UI keeps calling the API with relative URLs, so there is
no CORS, and the content-security policy (`connect-src 'self'`) stays the same.

When the Machine is stopped, the app's files come from the edge at once. API calls wait while
Fly starts the Machine, as they do today.

Nothing has been deployed. Everything here was built and tested locally with `wrangler dev` in
local mode, which needs no Cloudflare account. See "Local test" below.

## Files

| Path | What it is |
|---|---|
| `deploy/cloudflare/wrangler.jsonc` | The Worker: static assets from `dist/`, the paths that run the Worker first, and `ORIGIN`. |
| `deploy/cloudflare/src/index.js` | The Worker. It passes requests to the origin and serves the app's shell. |
| `deploy/cloudflare/scripts/prepare.mjs` | Copies the built UI to `dist/` without the `.br`/`.gz` siblings. Writes `dist/_headers` and `build/headers.js` from `crates/api/src/ui.rs`. |
| `deploy/cloudflare/package.json`, `package-lock.json` | Pins wrangler to an exact version (4.173.1). |
| `deploy/cloudflare/test/fly-proxy-sim.mjs` | A stand-in for Fly's proxy, used by the local test. |
| `.github/workflows/deploy-edge.yml` | Builds the UI with the pinned nsh and runs `wrangler deploy`. |
| `apps/ui/tests/edge.test.mjs` | The local test: wrangler dev in front of the real server. |

`dist/`, `build/` and `node_modules/` are generated and ignored (`deploy/cloudflare/.gitignore`).

## Where each request goes

| Request | Answered by | Worker runs? |
|---|---|---|
| A file of the build, such as `/nsh.e9853fc7f7.wasm` or `/manifest.webmanifest` | The edge's static assets, with the headers in `dist/_headers` | No |
| `/`, `/index.html`, or a deep link such as `/t/<id>` | The Worker, which returns `index.html` from the assets with the UI's security headers and `Cache-Control: no-cache` | Yes |
| A missing file: the last path segment has a dot, as in `/old.0123456789.js` | The Worker: `404 not found`, as `ui.rs` answers it | Yes |
| `/healthz`, `/mcp`, `/v1`, `/auth`, `/scim` and `/slack`, with their subpaths | The origin, unchanged | Yes |
| Any method other than GET or HEAD | The origin, unchanged. The server answers 405 for the UI's paths. | Yes |
| Any request with a `ko_canary` cookie that is not a file of the build | The origin, which checks the canary as it does today | Yes |

"Unchanged" means the Worker passes the method, path, query, headers and streamed body
through. That includes `Authorization`, `Cookie`, `Origin` and `X-Requested-With`. The Worker
returns the origin's status, headers (`Set-Cookie` and `Location` included) and body as they
came. It does not follow redirects, and it does not let Cloudflare's cache keep an origin answer
(`cache: "no-store"`). The only thing it changes is the `Host`, which becomes the origin's.

`not_found_handling` is `"none"`, not `"single-page-application"`. When `run_worker_first` is a
list, Cloudflare's asset server answers every miss with `index.html` and never runs the Worker.
That is the shared asset-worker code that wrangler dev also runs (`canFetch` keeps the SPA
fallback when `has_static_routing` is set). With that fallback, a missing file would get the
app's HTML with a 200, and a `ko_canary` request for a deep link would never reach the origin.
With `"none"`, the Worker does the fallback itself.

## What the owner sets up

All of this is free.

1. **A Cloudflare account** on the free plan, with a workers.dev subdomain. Choose the subdomain
   once in the dashboard under Workers & Pages. The Worker's address is
   `https://knowledge-ops.<subdomain>.workers.dev`.
2. **An API token** that can deploy Workers on that account. The dashboard's "Edit Cloudflare
   Workers" template is enough; limit it to the one account.
3. **Two repository secrets**, under Settings, Secrets and variables, Actions:
   - `CLOUDFLARE_API_TOKEN`: the token
   - `CLOUDFLARE_ACCOUNT_ID`: the account id, shown on the account's overview page

   The workflow fails at its first step, before doing anything, if either secret is missing.
4. **`KO_APP_URL` on the Fly app.** Set it to the edge's address once that is known; see the
   next section. It goes in `deploy/fly/fly.toml` under `[env]`. Then redeploy Fly.

### KO_APP_URL lets both addresses work

`KO_PUBLIC_URL` stays `https://knowledge-ops.fly.dev`. `KO_APP_URL` names where the app is also
served from (`https://knowledge-ops.<subdomain>.workers.dev`). With it set:

- **CSRF check.** A cookie request that changes state passes when its `Origin` is either address
  (`SignIn::check_csrf`). Any other origin is refused with `403 csrf`. Bearer tokens are not
  affected.
- **Sign-in emails.** The link opens the edge: `<KO_APP_URL>/auth/magic/verify?...`
  (`crates/api/src/magic.rs`, `SignIn::link_origin`). The session cookie is set on the
  workers.dev host. The same goes for an admin's "Copy a sign-in link".
- **OpenID Connect.** The callback stays `<KO_PUBLIC_URL>/auth/callback`. OIDC is not turned on
  today; if it is, people who sign in that way land on fly.dev.

Without `KO_APP_URL`, every cookie-authenticated POST, PUT or DELETE made through the edge is
refused with `403 csrf`, and sign-in emails link to fly.dev. `crates/api/tests/magic_links.rs`
(`an_app_origin_gets_the_links_and_passes_the_csrf_check`) checks both. Only an `https` address
is taken (or `http` on localhost, for a local run).

Session cookies have no `Domain` attribute (`ko_session` and `ko_login` are `HttpOnly;
SameSite=Lax`, with `Path=/` and `Path=/auth`). Through the Worker they belong to the workers.dev
host, which is what is wanted. A session made on fly.dev does not carry over to the edge, so
people sign in once more.

## Deploying

The owner allowed creating this one free Worker on a workers.dev address (2026-12-12), and
nothing beyond it.

1. Make sure the two secrets exist (above).
2. Ask for a deploy with a commit that creates or changes `deploy/cloudflare/deploy-request`.
   That file does not exist yet, on purpose: creating it starts a deploy. Any content works,
   for example the date and a reason. This is the same pattern as `deploy/fly/deploy-request`.
   Once the workflow is on the default branch, "Run workflow" on `deploy-edge` works too.
3. The workflow then:
   1. builds the UI with nsh v0.8.0, as `ui.yml` and `deploy-fly.yml` do;
   2. runs `npm ci` in `deploy/cloudflare` (wrangler 4.173.1, from the lockfile);
   3. runs `node scripts/prepare.mjs`;
   4. runs `wrangler deploy --dry-run` (bundles, uploads nothing);
   5. runs `wrangler deploy` with the two secrets as environment variables;
   6. checks that `/` on the printed workers.dev address has the UI's title, CSP and
      `Cache-Control`, and tries `/healthz` through the edge for up to about five minutes. That
      request may start the Machine. A failure there is only a warning.
4. Set `KO_APP_URL` (above) once the address is known.

**Deploys wait for CI (spec 0215).** Before any of step 3, a job `gate` checks that the run is on
`main` or `claude/knowledge-engine-planning-02h8j7` and waits, for up to 60 minutes, until the `ci`
and `ui` runs on the same commit have finished; it fails the deploy unless both succeeded, or if
either has no run on that commit after 15 minutes. `ci` includes this Worker's own suite
(`apps/ui/tests/edge.test.mjs`, job `edge-and-mods`). Details and caveats (no `[skip ci]`, deploys
from `main`): `docs/DEPLOY-FLY.md`, "Deploys wait for CI". UNVERIFIED until GitHub runs it.

The UI's files on the edge come from the commit that was deployed. A UI change reaches the edge
only through this workflow. `deploy-fly.yml` still builds the UI into the Fly image, so fly.dev
always has the UI that was deployed there. Deploy both after a UI change that needs a new API.

To deploy by hand from a machine that has the token, run `npm ci && npm run deploy` in
`deploy/cloudflare` after building the UI.

## Cost on the free plan

From Cloudflare's own pages, read on 2026-12-12:

- "Requests to static assets are free and unlimited." "There is no additional cost for storing
  Assets." But "when using run_worker_first, requests matching the specified patterns will
  always invoke your Worker script." ([Static Assets, Billing and
  limitations](https://developers.cloudflare.com/workers/static-assets/billing-and-limitations/))
- Workers Free: 100,000 requests a day, reset at midnight UTC; 10 ms of CPU time per HTTP
  request. ([Workers, Limits](https://developers.cloudflare.com/workers/platform/limits/))

Nothing here costs money unless the account is moved to a paid plan.

What counts toward the 100,000:

- each page load (the shell, `/` or a deep link);
- each API call (`/v1/*`, `/auth/*`, `/mcp`);
- each missing file.

Files of the build do not count. In the local test, two page loads, a sign-in and one question
made 18 Worker requests: 2 shells and 16 calls to the server on 11 different paths. At that
rate, 100,000 a day is about 5,000 such sessions.

## Limits

- **The daily cap.** Past 100,000 Worker requests a day, Cloudflare refuses the requests that
  would run the Worker until midnight UTC. Its docs say this is a 429, or the error page 1027.
  The files of the build keep coming, but every API call and every page shell fails, so the app
  does not work through the edge. fly.dev is not affected.
- **Upload size.** The free plan takes request bodies up to 100 MB (the Limits page above). The
  server accepts uploads up to 128 MiB (`UPLOAD_HARD_CAP` in `crates/api/src/files.rs`). Through
  the edge, an upload between 100 MB and 128 MiB fails at Cloudflare.
- **CPU time.** 10 ms per request on the free plan. Passing a request through is waiting, not
  computing, so this should hold. Not measured on Cloudflare.
- **Long waits and streams.** The Limits page says "There is no set time limit on individual
  subrequests," as long as the client stays connected. A wake (Fly holds the request, and the
  server holds it behind its early port for up to 120 s) and a long answer stream should
  therefore pass. Locally, streams pass chunk by chunk (see the test). On Cloudflare this is
  not verified, and in particular a hold close to 120 s was never tried there.
- **Static assets.** 20,000 files per version and 25 MiB per file on the free plan. The build
  has 42 files; the largest is the nsh wasm, at 11 MB.
- **`_headers`.** 100 rules, 2,000 characters a line ([Headers](https://developers.cloudflare.com/workers/static-assets/headers/)).
  `prepare.mjs` writes one rule for all files and one per content-hashed file (11 today), and it
  fails if either limit is passed.
- **Client address.** Fly sees Cloudflare's address, not the browser's. The server already uses
  only the socket peer, which on Fly is Fly's proxy (`ClientAddr` in `signin.rs`), so nothing
  that worked before changes.

## Differences from serving through Fly

| | Through Fly (`ui.rs`) | Through the edge |
|---|---|---|
| Security headers | `X-Content-Type-Options`, `Referrer-Policy`, `X-Frame-Options`, CSP on every UI response | The same values, read from `ui.rs` by `prepare.mjs`. Asset responses get them from `_headers`; the shell and the 404 get them from the Worker. |
| `Permissions-Policy: microphone=(self)` | Added to `ui.rs` by the voice work | Sent on every UI response. `prepare.mjs` takes the value from `ui.rs` once it is there, and uses `microphone=(self)` until then. |
| Cache rule | Hashed names: `public, max-age=31536000, immutable`; everything else and the shell: `no-cache` | The same, file by file, with the same `is_hashed` rule. The test compares every file. |
| Compression | The `.br`/`.gz` files that nsh writes | Cloudflare compresses by itself; the siblings are not uploaded. Locally wrangler sent `br`. Which encodings Cloudflare's network uses for assets on a workers.dev address is not verified. |
| `ETag` / 304 | None | Cloudflare sends an `ETag` on assets and answers `If-None-Match` with 304. The shell passes 304 through. |
| `Content-Type` | From `ui.rs`'s table | From the file extension. Every file of today's build had the same type locally. |
| Missing files | 404 `not found` | The same, answered by the Worker without asking the origin |
| Canary bundles | The server picks the bundle by cookie | The shell, deep links and any file the edge lacks go to the server with the cookie, which decides as before. A file whose name the edge has (a content-hashed name, `manifest.webmanifest`, the files under `browser.<hash>/`) comes from the edge's build even for a canary. A content-hashed name means the same bytes. A non-hashed file that a canary changed would come from the main build. |
| Sign-in and cookies | Host-only cookies on fly.dev | Host-only cookies on the workers.dev host, passed through unchanged. Sign-in emails land on `KO_APP_URL` when it is set (see above). |
| A wake | The page waits for the Machine to start; the early port then serves files before the server is ready | The page's files come at once. The API calls wait for the Machine, and the sign-in screen waits for `/auth/config`. |

## Rollback

Keep using `https://knowledge-ops.fly.dev`. It still serves the UI and the API, and nothing
here changes the Fly app.

Remove `KO_APP_URL` from the Fly app and redeploy. Sign-in emails then link to fly.dev again,
and cookie requests from the edge address are refused.

The Worker can stay or be removed (`npx wrangler delete` in `deploy/cloudflare` with the token,
or from the dashboard). Removing it changes nothing for fly.dev.

## Local test

`apps/ui/tests/edge.test.mjs` needs no Cloudflare account or network, and it never calls
fly.dev. It runs:

- the real server, `ko-server-scripted`, on a fixed loopback port;
- `fly-proxy-sim.mjs` in front of the server, standing in for Fly's proxy. It logs what reaches
  the origin, and while the server is down it holds requests and retries every 50 ms for up to
  two minutes;
- `wrangler dev --local` with `ORIGIN` pointed at the stand-in, with the proxy variables and any
  Cloudflare credentials removed from its environment.

```sh
(cd deploy/cloudflare && npm ci)
flock /tmp/ko-ui-build.lock sh -c 'node --test --test-concurrency=1 apps/ui/tests/edge.test.mjs'
```

The test checks these things:

- `/`, `/index.html` and deep links come from the edge, with or without `Sec-Fetch-Mode: navigate`,
  and never touch the origin. HEAD and 304 work.
- Every file of the build matches the origin's bytes and `Cache-Control`, and has the security
  headers. Missing files get 404 without touching the origin.
- Every server path, other methods, query strings and `ko_canary` requests reach the origin
  exactly once, with the origin's status and type.
- `Authorization` passes through. `/auth/login`'s 302 and `Set-Cookie` come back unfollowed. The
  OIDC callback through the edge sets `ko_session`, and the session works through the edge.
- A cookie POST from the edge's `Origin` is refused (`403 csrf`) while the public URL is the
  origin's, and passes with the public origin.
- A response is streamed: the stand-in's five chunks, 300 ms apart, arrive 300 ms apart. The
  real `/v1/ask` stream through the edge has the same events as directly.
- Chromium loads the app through the edge from a deep link and from `/`, signs in with a dev
  token and asks a question, with no CSP error. It fetches only `/v1` and `/auth` paths from the
  origin.
- **A sleeping origin.** The test stops the server, starts it again `EDGE_WAKE_DELAY_MS` later
  (default 4000), and times the same page through the Worker and directly through the stand-in.

Measured on 2026-12-12 (ms from the first request; the scripted server takes 1.5 to 2.4 s to
start after it is launched):

| Down for | Path | index.html | Page loaded | First API answer | Sign-in shown | Signed in |
|---|---|---|---|---|---|---|
| 4000 ms | through the Worker | 13 | 50 | 5654 | 5902 | 6135 |
| 4000 ms | directly | 6014 | 6052 | 6536 | 6645 | 6924 |
| 8000 ms | through the Worker | 11 | 36 | 9549 | 9910 | 10190 |
| 8000 ms | directly | 10414 | 10456 | 10968 | 11474 | 11804 |

Through the edge, the page and its code are there at once, and the sign-in screen shows about
0.7 to 1.6 s sooner. That is the time the browser otherwise spends fetching and compiling the
app after the Machine answers. The screen still waits for the server, because the app asks
`/auth/config` and `/v1/me` before it shows the sign-in form.

On Fly, "directly" is better than this test shows: the real `ko-server` binds its port early and
serves files before it is ready, which the scripted server does not do. Showing a screen without
waiting for the API would be a change in the UI, not here.

Chromium: the test uses Playwright's Chromium. When that is not installed, set
`EDGE_CHROMIUM=/path/to/chrome`.
