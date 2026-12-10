# 0083: Sign-in over https, a first sign-in, and a key the server has not seen

- **Wave:** 36
- **Crates:** none expected (report product faults; do not fix them)
- **Depends on:** 0079

## Goal

Spec 0079 ran sign-in against Dex over plain http on localhost with the bootstrap admin
only. Cover what it left out.

## Files you own

`scripts/real/oidc*`, `apps/ui/tests/oidc-real*`, `deploy/dex/**`.

## Behaviour

Extend `scripts/real/oidc.sh` and the browser tests (keep the existing ones passing):

1. **https issuer.** Dex serves TLS with a certificate the script generates (its own
   throwaway CA; `openssl`), on a name that is not loopback-only in the server's eyes if
   that can be arranged without editing system files (for example `https://localhost`
   is fine if nothing better is possible: say which). The server must trust the CA only
   through its documented means (find it: `SSL_CERT_FILE` or whatever `reqwest` in this
   build honours); the browser through Playwright's context options for that CA or
   `ignoreHTTPSErrors` for the Dex origin only, stated in the report. If the server cannot
   be made to trust a private CA at all, that is a finding.
2. **A first sign-in that creates a person.** A second Dex user in the allowed domain who
   does not exist in the workspace signs in: record what happens (auto-provisioned with
   which role and name, or refused with which message) and assert it matches
   `crates/auth/src/signin.rs` and `docs/DEPLOY.md`. Then an admin deactivates that person
   through the API or UI and the next sign-in is refused.
3. **A signing key the server has not seen.** Restart Dex (memory storage: new keys) while
   the server keeps running, sign in again: it must succeed (the server refetches keys) and
   the session made before the restart keeps working or is refused: record which.
4. **Session survives a server restart** when `KO_DATABASE_URL` is set (Postgres 16 runs
   on 127.0.0.1:55432, user `ko`, trust auth; create and use only database `ko_w83`), and
   does not when it is unset: record both.

## Acceptance tests

`scripts/real/oidc.sh` exit 0 with every item above reported as passed, failed (with the
product fault located) or not run and why.

## Out of scope

Other providers. SCIM.
