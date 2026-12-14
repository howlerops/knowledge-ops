# 0215: Deploys wait for green CI on the same commit

- **Wave:** 115
- **Crates:** `ko-api` (`/healthz` build fields only), `ko-store-pg` (tests only); workflows and deploy files
- **Depends on:** 0152 (Fly deploy), 0120 (local mods), the edge deploy (`deploy/cloudflare`, `docs/DEPLOY-EDGE.md`)
- **Plan reference:** gap audit 2026-12-14, gap 1 (`areas/07-ops.md` #3-5, `areas/08-tests-ci-docs.md` #1-5)

## Goal

A change reaches production only after the tests that guard production have passed, on the same
commit, from an allowed branch. Today a commit that changes `deploy/fly/deploy-request` deploys from
any branch while CI is still running; the Postgres tests skip in CI; the Omnigraph, mods and edge
Worker suites run nowhere; `/healthz` cannot say which build answers; and Fly has no written way back.

## Files you own

- `.github/workflows/ci.yml`, `.github/workflows/deploy-fly.yml`, `.github/workflows/deploy-edge.yml`,
  `.github/workflows/omnigraph.yml` (new)
- `crates/store-pg/tests/**`
- `apps/ui/tests/mods/**`, `apps/ui/src/mods/tree.ts` (token list only)
- `crates/api/src/idle.rs` (the `/healthz` answer only), and the two `/healthz` shape checks that pin
  its keys: `crates/api/tests/idle_exit.rs` (`healthz_shows_only_a_timestamp_and_is_not_activity`),
  `scripts/real/idle_exit.sh` (one `jq` line)
- `deploy/fly/Dockerfile.server` (build arguments only), `deploy/docker/**`
- `docs/DEPLOY-FLY.md`, `docs/DEPLOY-EDGE.md`, this spec, `work/items/0215.toml`

## Public API (contract)

`GET /healthz` (served by `crates/api/src/idle.rs`) answers, additively:

    {"status":"ok","next_due_at":<RFC 3339 or null>,"commit":"<hex id or unknown>","built_at":"<RFC 3339 or unknown>"}

`commit` and `built_at` come from the compile-time environment variables `KO_BUILD_COMMIT` and
`KO_BUILD_TIME` (set by the Dockerfiles from build arguments of the same names). A value that is not
a 7 to 64 character lowercase hex id (commit) or a plain UTC timestamp (time) reads `unknown`.

## Behaviour

1. `deploy-fly` and `deploy-edge` keep their triggers (a push that changes their deploy-request
   file; manual dispatch) and everything they deploy today.
2. Each has a first job, `gate`, with only `actions: read`. It fails unless the run's ref is
   `refs/heads/main` or `refs/heads/claude/knowledge-engine-planning-02h8j7`.
3. The gate then polls the GitHub REST API for the runs of `ci.yml` and `ui.yml` whose `head_sha` is
   the commit being deployed, across events (`pull_request` and `push`). For each workflow it takes
   the newest run of each event. It waits while any of those is not completed, for up to 60 minutes.
   It passes only when each of the two workflows has at least one such run and every one of them
   concluded `success`. A workflow with no run on the commit after 15 minutes fails the gate with a
   message that says why (for example a push to `main`, where `ui` does not run).
4. The deploy job `needs: gate`. One concurrency group per Fly app for both triggers.
5. `deploy-fly` has a dispatch input `image`: a Fly registry image of the same app
   (`registry.fly.io/<app>:<tag>` or `registry.fly.io/<app>@sha256:<64 hex>`), checked strictly. When
   set, the gate still checks the branch but does not wait for CI (the image was built and gated by
   an earlier deploy), the deploy runs `flyctl deploy --image` without building, and the health check
   does not insist on the current commit.
6. `deploy-fly` passes `KO_BUILD_COMMIT` (the commit) and `KO_BUILD_TIME` (UTC, at build) as build
   arguments; after a build deploy the health check waits until `/healthz` reports that commit.
7. `ci.yml`'s `check` job has a Postgres 16 service and sets `KO_TEST_DATABASE_URL`, so the database
   tests run in `scripts/check.sh`; `KO_TEST_REQUIRE_DATABASE=1` makes the store-pg tests fail, not skip,
   when the URL is missing.
8. The store-pg tests never run a bare `ANALYZE` (which analyses every table of the shared database,
   including other tests' private schemas): they analyse their own schema's tables only. The buffer
   comparison of `the_narrow_statement_has_the_plan_of_the_statement_before_0157` takes the least of
   three interleaved measurements of each statement.
9. `ci.yml` runs the mods contract suite, the mods UI suite and the edge Worker suite
   (`apps/ui/tests/edge.test.mjs`) in a job `edge-and-mods`. A new workflow `omnigraph` runs the
   backend's tests (all but `real_s3`, which skips without its bucket) and clippy.
10. The mods token list covers every colour of `theme.json` (glass, wash and chart were missing).

## Acceptance tests

- `crates/api/tests/idle_exit.rs::healthz_shows_only_a_timestamp_and_is_not_activity` (rules in Public API).
- `cargo test -p ko-store-pg`, `-p ko-control-pg`, `-p ko-auth`, `-p ko-api` with `KO_TEST_DATABASE_URL`
  set pass (rule 7, 8).
- `node apps/ui/tests/mods/run.mjs` passes (rule 10).
- `sh deploy/docker/test_healthcheck.sh` and `bash scripts/check_fly.sh` pass; every workflow parses as YAML.
- Unverified until GitHub runs them: the gate (rules 2-4), the rollback (5), the build arguments (6),
  the CI jobs (7, 9).

## Out of scope

Branch protection and repository settings (advice only, in `docs/DEPLOY-FLY.md`), a staging app,
GitHub environments, database backups before a deploy.
