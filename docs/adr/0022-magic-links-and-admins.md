# ADR 0022: Sign-in by emailed link, invited members, and who is an admin

- **Status:** proposed 2026-12-11 by worker w0208 (spec 0208). The owner approves or reverses it
  with the merge.
- **Date:** 2026-12-11

## Context

Sign-in is OpenID Connect (spec 0040) or a dev bearer token. The live deployment has only dev
tokens, and OIDC resolves the workspace from the email's domain, which cannot work for a person
on a public mail domain. The owner asked for magic links and a way to manage admins. The
deployment is one `ko-server` process with Postgres (`KO_STORE=postgres`, `KO_DATABASE_URL`) and
the worker inline; sessions are `PgSessions` there and `MemorySessions` without a database.

## Decision

1. **A member is a `Person` node with an email; admin is the role `admin`.** That is how admin is
   represented today (`ROLE_ADMIN`, the edge `HAS_ROLE`, `Action::Admin`), and it stays the only
   representation: granting admin links the role, removing it unlinks the role and keeps `member`.
   What invitations add (who invited, when, last sign-in) goes in the existing `internal`
   `ScimUser` node of the person, beside `active`. One email belongs to one workspace: a second
   workspace (or a workspace whose registered domain is the email's) answers 409. A sign-in by an
   existing person's exact normalised email resolves to that workspace first, the domain rule second
   (this also lets OIDC sign in an invited person on a public domain, through a new defaulted
   `Directory::member_by_email`).
2. **Tokens are one-time rows beside the sessions.** A token is 32 random bytes; only its SHA-256 is
   stored, with tenant, person, and expiry. Redeeming deletes the row in one statement
   (`DELETE ... RETURNING`), so of any number of concurrent finishes, in any number of processes,
   exactly one gets it; an expired or unknown token is 410 for everyone and a token that exists is
   gone after one try. A `MagicTokens` trait lives in `ko-auth` with `MemoryMagicTokens` and
   `PgMagicTokens`; a `SessionStore` may carry one (`SessionStore::magic_tokens`), so the tokens live
   where the sessions live: with `KO_DATABASE_URL` they are in Postgres (a restart or a second
   process loses and double-spends nothing); without it they are in process memory and a restart
   drops pending links (which expire in at most 30 minutes anyway), and two processes would not
   share them (the same limit sessions have there).
3. **Where the table is made.** `ko-control-pg` is closed and owned by another item, so the table
   (`magic_tokens`, `CREATE TABLE IF NOT EXISTS`) is made by `PgMagicTokens::ensure_schema` at
   start, from `assemble`. A later migration in `ko-control-pg` with the same statement is harmless.
   This puts `sqlx` (already in the workspace) in `ko-auth`.
4. **Links never sign in on GET.** `GET /auth/magic/verify?token=` only redirects to `/?magic=<token>`
   (mail scanners follow links); the page's button calls `POST /auth/magic/finish`, which needs the
   same CSRF headers as every cookie request (`X-Requested-With: ko`, same-origin `Origin`), so a
   hostile site cannot log a browser in as the attacker. Finish consumes the token, runs the standing
   gate (erased, deactivated), and opens the same cookie session as OIDC.
5. **No enumeration.** `start` answers 202 with one fixed body for every well-formed address, does
   the same directory scan for known and unknown addresses, sends the mail from a background task
   (Resend can be slow), and never answers sooner than a floor (250 ms). Per-email and per-address
   limits, and the 5-live-tokens cap, are all answered with the same 202 (per-address with 429,
   which says nothing about an address). Unknown or inactive addresses get no mail.
6. **Mail** is a `Mailer` trait in `ko-auth`: `ResendMailer` (`POST /emails`, bearer key, no
   redirects, fixed error texts that carry no URL, address or key), `RecordingMailer` for tests, and
   none (links are off and `/auth/config` says so). The endpoint can be changed in code only (tests
   use a stub on 127.0.0.1), never from the environment.
7. **Admins.** Admin routes are `Action::Admin`, audited with ids only. The last active admin
   cannot be demoted, deactivated or erased (409 `last_admin`, a person counts only if active, not
   erased, and not a break-glass identity: a dev token's person is not an admin member). A workspace
   with a SCIM token refuses what SCIM owns: adding people, renaming, activating and deactivating,
   and removing an admin role a group granted (409 `scim_managed`). Person erasure also blanks the
   person's email in the graph (a marked commit, so the purge reaches history) and deletes their
   pending tokens.
8. **First admin.** `KO_BOOTSTRAP_ADMIN_EMAIL`, read at start by `serve_with` for the `KO_DEV_TENANT`
   workspace: if it has no active admin member (break-glass identities do not count) that email is
   added as an admin. It is never logged or written anywhere else.

## Consequences

- A person can be let in with no mail provider: an admin hands them a one-time link (30 min).
- The in-memory limiter for per-email and per-address starts is per process; the 5-live-token cap is
  shared (it is in the table).
- A deactivated person's sessions are ended in the store that holds them; with Postgres sessions that
  is every process. There is no per-request deactivation gate (erasure has one).
- Email addresses are personal data and appear only in the admin member routes and the mail itself.
  Old graph history of an invited address is blanked on erasure only.

## Alternatives considered

- Tokens in the graph or in `SecretStore`: not atomic across processes.
- A `ko-control-pg` migration and `PgMagicTokens` there: the right home; needs a patch to a closed
  crate owned by another item, so it is deferred (point 3).
- Signing in on GET: refused, scanners follow links.
- A token bound to the browser that asked: refused by the spec (a person opens mail on a phone).
