# 0209 (code): sign-in by link and a Members screen

- **Wave:** 113
- **Crates:** none (`apps/ui`)
- **Depends on:** 0207, 0208

## Files you own

`apps/ui/**`.

## Read first

`crates/api/AGENTS.md` (the sections for spec 0208: magic links and members),
`docs/adr/0022-magic-links-and-admins.md`, `crates/api/src/magic.rs` and `members.rs` for the
exact fields and error codes, `apps/ui/README.md` (spec 0203 overflow check).

## What to build

1. **Sign-in screen.** Read `GET /auth/config`. When `magic_link` is `true` (a missing key
   means off): an email field and "Email me a sign-in link" as the main action;
   `POST /auth/magic/start {email}`; then a "Check your email" state that says the same
   thing for any address (the link lasts 15 minutes, look in spam, "Use a different
   address", "Send again" enabled after 30 s). 400 shows "That does not look like an
   email address"; 429 `rate_limited` shows when to try again from
   `details.retry_after_seconds`. The dev-token field stays, folded under "Sign in with
   a token" when magic links are on. OIDC button unchanged when configured.
2. **Link landing.** The app opened at `/?magic=<token>`: a "Sign in to <workspace>"
   card with one "Sign in" button (never sign in automatically);
   `POST /auth/magic/finish {token}` with the cookie-request headers the app already
   sends (`X-Requested-With: ko`); on 200 remove `magic` from the address bar
   (`history.replaceState`) and load the app signed in by cookie. 410 `link_invalid`:
   "This link has been used or has expired" with the email form to get a new one. 403
   `deactivated` and `person_erased` show their plain reason. `/?signin_error=link_invalid`
   shows the same expired state. The token is never written to storage or logs.
3. **Members screen** (Settings → Members, admins only; hidden for others, and the
   routes' 403 handled). `GET /v1/members`: searchable list with name, email, an Admin
   badge, Pending (never signed in), Deactivated, last sign-in as relative time. Actions
   a row (a menu on a phone): make admin / remove admin, deactivate / reactivate, rename,
   "Copy a sign-in link" (`POST /v1/members/{id}/signin-link`; show the link once with a
   copy button and when it expires; say it works once). "Add member": email, name, admin
   switch, "Email them a sign-in link" switch (shown only when `magic_link` is on) →
   `POST /v1/members`. Errors in words: `already_member`, `email_in_use`, `last_admin`
   ("There must be at least one admin"), `scim_managed` (when `scim_managed` is true the
   SCIM-owned actions are disabled with that reason), `break_glass_identity`,
   `member_inactive`, `too_many_links`. The last active admin's "remove admin" and
   "deactivate" are disabled with the reason before the server refuses. Changing your
   own row asks for confirmation.
4. **Sign out** ends the cookie session (`POST /auth/logout`) as today; check it works
   for a magic-link session.
5. Mock API in the server's exact shapes, tests on phone and desktop for every state
   above, the 0203 overflow check on the new screens at 320, 375, 393 and 430 wide, a
   real-server test (add a member with the dev token, make a sign-in link, finish it in
   a fresh browser context, see the app signed in as that member, sign out), screenshots
   in `apps/ui/docs/`.

## Acceptance

`npx tsc -p .` clean, web build ok, `node apps/ui/tests/run.mjs` and
`node apps/ui/tests/run-real.mjs` pass, `scripts/adlc lane 0209 --owned-only`. A server
route that is missing or differs from its documentation: do not change the server,
report it exactly.
