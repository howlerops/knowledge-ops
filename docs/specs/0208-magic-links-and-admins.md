# 0208 (code): sign in by emailed link, invitations, and managing admins

- **Wave:** 112
- **Crates:** `ko-auth`, `ko-api`
- **Depends on:** 0040, 0196

## Files you own

`crates/auth/**`, `crates/api/src/signin.rs`, `crates/api/src/magic.rs` (new),
`crates/api/src/members.rs` (new), `crates/api/src/directory.rs`, `crates/api/src/auth.rs`,
`crates/api/src/lib.rs` (routes), `crates/api/src/serve.rs`, `crates/api/src/config.rs`,
`crates/api/tests/magic_links.rs`, `crates/api/tests/members.rs`, `crates/api/AGENTS.md`
(your section), `crates/auth/AGENTS.md`, `docs/adr/0022-magic-links-and-admins.md`,
`deploy/fly/README.md` (the settings you add, if that file exists).

## Why

The owner: "Can we also add magic links to the app? And a way to manage admins?" Today a
person signs in by OpenID Connect (spec 0040) or a dev token; the live deployment has
only dev tokens. Sign-in resolves the workspace from the email's domain, which cannot
work for a person on a public mail domain (the owner uses one).

## What to build

Write ADR 0022 first (short). Read `crates/api/src/signin.rs`, `crates/auth/src/*`,
`crates/api/src/auth.rs` and `crates/api/src/admin.rs` before designing: reuse the cookie
session, CSRF defence, rate limit, `check_standing` (erased and deactivated people) and
the directory; do not build a second session system.

1. **Members and invitations.** An admin can add a person to the workspace by email
   (any domain), with a name and whether they are an admin. A sign-in by that exact
   (normalised) email resolves to that workspace and person without the domain rule. An
   email may belong to one workspace only in this version (state the rule; 409
   otherwise). Members can be deactivated and reactivated (deactivation revokes their
   sessions at once, as erasure does).
2. **Magic links.**
   - `POST /auth/magic/start { email }` always answers 202 with the same body and takes
     about the same time whether or not the email is known (no account enumeration). For
     a known, active member it creates a single-use token: 32 random bytes, only its
     SHA-256 stored, 15 minutes to live, at most 5 live tokens an email, rate-limited per
     email and per client address, and sends the email. Unknown emails get nothing.
   - The link is `GET /auth/magic/verify?token=…`. It must not sign in on GET (mail
     scanners follow links): it serves a tiny page (or redirects into the app at
     `/?magic=…`) whose "Sign in" button POSTs `POST /auth/magic/finish { token }`. Finish
     consumes the token atomically (second use: 410), runs `check_standing`, opens the
     same cookie session as OIDC, and returns where to go. A token is bound to nothing
     but itself (a person may open the mail on another device), which is why it is
     single-use, short-lived and never logged.
   - Tokens, token hashes in logs, and link URLs are never logged. Store pending tokens
     where sessions are stored so that a restart or a second process does not lose or
     double-spend them (if sessions are in memory in this deployment, say so in the ADR
     and what that means; prefer the Postgres path that exists).
   - Sending mail: a `Mailer` trait in `ko-auth` with (a) an HTTP sender for Resend's API
     (`POST https://api.resend.com/emails`, bearer key) configured by `KO_MAIL_PROVIDER=resend`,
     `KO_MAIL_API_KEY`, `KO_MAIL_FROM`, and `KO_PUBLIC_URL` for the link's origin; (b) a
     recording mailer for tests; (c) none configured: `start` still answers 202, sends
     nothing, and `/auth/config` says magic links are off. The mail is plain text plus a
     minimal HTML part: one sentence, the link, when it expires, "ignore this if it was
     not you". No tracking. Tests never reach the network.
   - `/auth/config` reports which sign-in methods are on.
3. **Admin-made sign-in links.** `POST /v1/members/{id}/signin-link` (admin only, audited)
   returns a one-time link of the same kind (30 minutes) for the admin to hand over
   themselves. This works with no mail provider and is how a first person gets in.
4. **Managing admins.** Find how "admin" is represented today and keep one
   representation. Routes (admin only, audited, same error shape as the rest):

       GET    /v1/members                 list: id, name, email, admin, active, last sign-in, invited_by, pending
       POST   /v1/members                 { email, name?, admin? } -> 201 (optionally sends the magic link: { send_link: true })
       PATCH  /v1/members/{id}            { admin?, active?, name? }
       POST   /v1/members/{id}/signin-link

   Rules, each with a test: the last active admin cannot be demoted, deactivated or
   erased (409 `last_admin`); an admin cannot demote or deactivate themselves if that
   would leave none; a dev or break-glass token is not counted as an admin; granting and
   removing admin, invitations and link creation are written to the audit log with who
   did it; a workspace managed by SCIM refuses member changes that SCIM owns (state
   which). Emails are personal data: they appear only in these admin routes and
   `/v1/me`, never in logs, and person erasure removes them and any pending tokens.
5. **First admin.** `KO_BOOTSTRAP_ADMIN_EMAIL` (optional): at start, if the workspace has
   no active admin member with a sign-in email, that email is added as an admin member.
   It is read from the environment only, never written to the repository or logged.

## Acceptance

fmt, clippy `-D warnings` and tests for `ko-auth` and `ko-api` (with
`KO_TEST_DATABASE_URL`): every rule above, including no enumeration (same status and
body), single use under two concurrent finishes, expiry by the test clock, rate limits,
GET never signs in, deactivated and erased people refused, last-admin protection, and
two processes sharing tokens if the store is shared. `scripts/adlc lane 0208 --owned-only`.
If a closed crate (`control`, `control-pg`) or another crate must change, do not edit
it: write `/var/tmp/0208.patch`, explain it, and mark dependent tests ignored with that
reason.
