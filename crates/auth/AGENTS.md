# ko-auth

Sign-in: OIDC, cookie sessions, SCIM provisioning. Spec `docs/specs/0040-auth.md`.

Read the root `AGENTS.md` first.

## Invariants

- Layer: same as `ko-control` and `ko-graph`, so it depends on neither. Registry and graph
  access is the `Directory` trait, which `ko-api` implements (`crates/api/src/directory.rs`).
  Every `Directory` call names the tenant.
- ID tokens: only RS256 and ES256, the key comes from the provider's own JWKS by `kid`
  (header `jwk`/`jku`/`x5u` are ignored), then `iss`, `aud`/`azp`, `exp`, `iat` (60 s skew),
  `nbf`, `nonce`, `email_verified == true` (bool or `"true"`; absent is unverified), domains.
  All time checks use the injected `Clock`. Unknown `kid` refreshes the JWKS at most once per
  `min_refresh` (30 s default). The issuer must be https (http only for loopback).
- Sessions: id is 32 random bytes; the store keeps SHA-256 only; idle 12 h, absolute 7 days.
- SCIM: PUT without `active` does not reactivate; userName is immutable; group names equal to
  a role name grant that role, any other name is a team. The directory only takes back what a
  group granted.
- Secrets (`Secret`, `SessionId`) redact in `Debug`. Never log codes, tokens or ids.

## Testing

`testkit` feature: `FakeOidc`, an in-process provider (axum on 127.0.0.1) signing real JWTs
with fixed fixture keys in `testdata/` (ES256 x2, RS256; TEST ONLY). `ko-auth` enables it for
itself through a dev-dependency on itself; `ko-api` enables it for tests and the scripted
server. `tests/common` has a multi-tenant in-memory `Directory`.

## Revocation and restore (spec 0196)

- `SessionStore::revoke_all_for(person)` is what the erase route calls (through `Authenticator::revoke` in
  `ko-api`). It reaches only the store it is called on: a per-process `MemorySessions` of another server
  process is not reachable, so `ko-api` also refuses an erased person on every request (the gate in `auth.rs`).
- `Session.created_at` is what makes "old sessions stay dead" after a restore: `ko-api` compares it with the
  `restored_at` the graph keeps. Nothing in this crate changed for 0196.

## Sign-in links (spec 0208, ADR 0022)

- `magic.rs`: `MagicToken` (32 random bytes, 43 chars, redacts in `Debug`), `MagicTokens` (`issue`, `redeem`,
  `revoke_person`), `MemoryMagicTokens` and `PgMagicTokens`. Only the SHA-256 is stored. `redeem` removes the row in one
  step (`DELETE ... RETURNING` / one lock), so a token works once across threads and processes; an expired token that is
  found is removed too. Time is passed in (`now`), never read here. At most `MAX_LIVE_TOKENS` (5) live tokens a person;
  `PgMagicTokens` serialises one person's issuing with an advisory lock.
- The Postgres table (`magic_tokens`) is made by `PgMagicTokens::ensure_schema` (`CREATE TABLE IF NOT EXISTS`), not by a
  `ko-control-pg` migration, because that crate is closed and belongs to another item. A migration with the same statement
  can replace it later. This puts `sqlx` (same version and features as `ko-control-pg`) in this crate.
- `SessionStore::magic_tokens()` (default `None`) lets a store carry its tokens: `MemorySessions` does; `ko-api` wraps
  `PgSessions` so Postgres sessions carry `PgMagicTokens`.
- `mail.rs`: `Mailer`, `Mail` (redacts), `sign_in_mail` (plain text + minimal HTML, no tracking), `ResendMailer` (bearer key,
  no redirects, 10 s timeout, fixed error texts; `with_endpoint` is for tests against 127.0.0.1 and is never read from the
  environment), `RecordingMailer` (`failing()` for the failure case). Nothing prints an address, link or key.
- `Directory::member_by_email` (default: nobody) finds a member by exact email in any workspace; `resolve_sign_in` tries it
  before the domain rule.
- Tests: `tests/magic.rs` (memory, and Postgres with `KO_TEST_DATABASE_URL`, in a private schema), `tests/mail.rs` (stub on
  127.0.0.1). No sleeps: expiry is by the time passed in.
