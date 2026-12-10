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
