# 0152: A Fly deployment on the Postgres store, deployed from GitHub

- **Wave:** 80
- **Crates:** none
- **Depends on:** 0103, 0121, 0143
- **Plan reference:** `docs/DEPLOY-FLY.md`, `docs/DEPLOY.md`, ADR 0016, ADR 0017

## Goal

The owner wants to deploy to Fly, driven from GitHub. Today `deploy/fly` runs the
Omnigraph server on a volume and nothing deploys it. When this is done there is a Fly
configuration for `ko-server` with `KO_STORE=postgres`, the text index on a volume, and
a GitHub workflow that deploys it when asked, with the Fly token as a repository secret
the owner adds.

## Files you own

- `deploy/fly/**`
- `.github/workflows/deploy-fly.yml`
- `docs/DEPLOY-FLY.md`
- `scripts/check_fly.sh` (new; a static check `scripts/check.sh` can call. Do not edit
  `scripts/check.sh`: report the one line to add.)

## Behaviour

1. `deploy/fly/fly.toml` runs `ko-server` (image built from
   `deploy/docker/Dockerfile.server`, or `deploy/fly/Dockerfile` over it if the Fly
   entrypoint is still needed) with `KO_STORE=postgres`, `KO_INDEX_DIR` and
   `KO_VAULT_DIR` on the mounted volume, and the existing idle-exit and health settings.
   The Omnigraph variant is kept as `deploy/fly/fly.omnigraph.toml`, not deleted.
2. Secrets are never in files. The document lists every secret the app needs by name
   (`KO_DATABASE_URL`, `KO_MASTER_KEY`, the model provider key, the object storage keys
   if a bucket is used, sign-in settings: read `docs/DEPLOY.md` section 6 for the real
   list) and the exact `fly secrets set NAME=...` form with placeholders, for the owner
   to run on their own machine.
3. `.github/workflows/deploy-fly.yml`: `workflow_dispatch` only (inputs: app name,
   region optional), no deploy on push. It uses the repository secret `FLY_API_TOKEN`,
   fails with a clear message when the secret is missing, builds through Fly's builder
   (`flyctl deploy --remote-only --config deploy/fly/fly.toml`), then calls the app's
   `/healthz` and fails if it is not healthy within a few minutes. Pin the actions it
   uses by full commit SHA as the other workflows in `.github/workflows` do (look at
   how they pin). Minimal `permissions`. No secret is echoed.
4. One Machine only: the workflow and the config do not scale the count, and the
   document repeats why (`docs/HANDOFF.md`: one process per tenant graph).
5. `docs/DEPLOY-FLY.md` gets a "First deployment" section in order: create the app and
   the volume, get a Postgres (name the options without choosing a vendor: Fly's
   managed Postgres, or any hosted Postgres 16; state what the role needs, from
   `docs/DEPLOY.md`), set the secrets, add `FLY_API_TOKEN` (a deploy token scoped to
   the one app: `fly tokens create deploy -a <app>`) as a repository secret, run the
   workflow. Each Fly setting or command you could not check against a real Fly keeps
   or gets the **UNVERIFIED** mark. Nothing here is run against Fly by you.
6. `scripts/check_fly.sh` checks statically what can be checked without Fly: the toml
   parses, the env names it sets are names the server reads (grep the settings table
   in `docs/DEPLOY.md`), no value looks like a secret, the workflow file parses as YAML
   and has no `push:` trigger.

## Acceptance tests

- `scripts/check_fly.sh` exits 0, and exits non-zero when a secret-looking value or a
  `push:` trigger is added (show both in your report, then restore).
- `docker build -f deploy/docker/Dockerfile.server` is NOT required here (CI builds
  the image); if `deploy/fly/Dockerfile` changes, say what CI job covers it or that
  none does.

## Out of scope

Installing `flyctl`, calling any Fly API, deploying, creating secrets anywhere,
changing the server, Helm.
