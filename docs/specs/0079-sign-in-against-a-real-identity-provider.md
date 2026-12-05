# 0079: Sign-in against a real identity provider

- **Wave:** 35
- **Crates:** none expected (`ko-auth`, `ko-api` only if a fault is found: report it first)
- **Depends on:** 0070
- **Plan reference:** `docs/DEPLOY.md` ("Dex was not run")

## Goal

OIDC sign-in has only been tested against a mock issuer written in this repository. Run it
against Dex (a real provider, image `dexidp/dex:latest`, already pulled) with
`deploy/dex/config.yaml`, through the real UI in a real browser.

## Files you own

`scripts/real/oidc*`, `apps/ui/tests/oidc-real*`, `deploy/dex/**`. Anything else: report.

## Behaviour

1. `scripts/real/oidc.sh` starts Dex in Docker (`--network host`; this Docker has no bridge
   network), starts `ko-server` with `KO_OIDC_*` pointing at it, no dev token, a vault and
   whatever else sign-in requires, serving the built UI, and runs the browser test.
2. `apps/ui/tests/oidc-real.test.mjs` (Playwright, as `real.test.mjs` does): open the UI,
   press the sign-in button, fill Dex's own login form with the static test user, land back
   in the app signed in, call an authenticated route successfully, reload and stay signed
   in, sign out and be refused. Also: a wrong password stays at Dex; a user whose email
   domain is outside `KO_OIDC_ALLOWED_DOMAINS` is refused with a readable message.
3. Record what Dex actually sends that the mock did not (claims, `email_verified`, key
   algorithm, discovery fields, `nonce`, PKCE) and any fault found.

## Acceptance tests

`scripts/real/oidc.sh` run by you, exit 0, full output in the report.

## Out of scope

Keycloak, Okta, Entra, Google. SCIM.
