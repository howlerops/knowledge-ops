# 0217 (code): sign-in limits per person, no permanent admin token in production

- **Wave:** 115
- **Crates:** `ko-auth`, `ko-control-pg`, `ko-api`; the edge Worker (`deploy/cloudflare`); the web UI
- **Depends on:** 0040, 0196, 0208
- **Audit reference:** `gap-audit-2026-12-14` gap 3, `areas/06-auth-security.md` #1-6

## Goal

Nobody can block sign-in for everyone, a flood of link requests cannot use up the mail quota,
and production no longer needs `KO_DEV_TOKEN`. Rate limits count the real client (not Fly's
proxy or Cloudflare), link mail has daily caps kept in Postgres, emailed links are enough for
the server to start, the token box leaves the public sign-in page, a person connects an MCP
client with a token of their own, and sign-ins appear in the audit ledger.

## Files you own

`crates/api/src/{signin.rs,magic.rs,auth.rs,main.rs,mcp.rs,members.rs,audit.rs}`,
`crates/api/src/config.rs` (the sign-in settings and the session wiring only),
`crates/api/src/lib.rs` (three routes and nothing else; reported),
`crates/auth/**`, `crates/control-pg/migrations/0007_signin_limits.sql`,
`crates/control-pg/src/{signin.rs,migrate.rs (one entry),lib.rs (exports)}`,
`crates/control-pg/tests/signin_limits.rs`, `crates/api/tests/signin_limits.rs`,
`deploy/cloudflare/src/**`, `deploy/cloudflare/test/client-ip.test.mjs`,
`deploy/cloudflare/package.json` (a test script), `apps/ui/src/screens/SignIn.tsx`,
`apps/ui/src/screens/Settings.tsx`, `apps/ui/src/screens/McpTokens.tsx` (new),
`apps/ui/src/api/client.ts` and `types.ts` (additive), `apps/ui/tests/signin.test.mjs` (new),
`apps/ui/tests/run.mjs` (one line), `apps/ui/tests/mock-api.mjs` (one small block),
`docs/DEPLOY-SIGNIN-LIMITS.md` (new, short).

## Public API (contract)

`ko-auth`:

```rust
pub trait SignInCounts: Send + Sync {
    /// Counts one use of `key` (already a hash) of `kind` on `day`; the count after it.
    async fn bump(&self, kind: &str, key: &str, day: NaiveDate) -> Result<u32, CountError>;
}
pub struct MemorySignInCounts;           // in memory, clones share
pub trait PersonalTokens: Send + Sync {
    async fn create(&self, tenant, person, name: &str, now, ttl: Duration, max_live: usize)
        -> Result<Option<(PersonalTokenInfo, PersonalToken)>, PersonalTokenError>;
    async fn list(&self, tenant, person, now) -> Result<Vec<PersonalTokenInfo>, PersonalTokenError>;
    async fn revoke(&self, tenant, person, id: Uuid) -> Result<bool, PersonalTokenError>;
    async fn revoke_person(&self, person) -> Result<usize, PersonalTokenError>;
    async fn find(&self, token: &PersonalToken, now) -> Result<Option<PersonalTokenGrant>, PersonalTokenError>;
}
pub struct MemoryPersonalTokens;
pub struct PersonalToken;                 // `ko_mcp_` + 43 URL-safe characters; Debug redacts
pub fn admin_link_mail(to: &str, admin_name: Option<&str>) -> Mail;
// SessionStore gains (default None): fn sign_in_counts(&self), fn personal_tokens(&self)
```

`ko-control-pg`: `PgSignInCounts`, `PgPersonalTokens` (migration 7 `signin_limits`).

`ko-api`: `SignIn::{with_client_ip, with_edge_secret, with_trust_fly, with_audit_tenant,
with_sign_in_counts, with_personal_tokens, with_link_caps}`; routes `GET/POST /v1/me/mcp-tokens`,
`DELETE /v1/me/mcp-tokens/{id}`.

## Behaviour

1. **The real client.** The limiters key on the client address found this way: with Fly's
   header trusted (`KO_TRUST_FLY_CLIENT_IP`, default on when `FLY_APP_NAME` is set), the
   `Fly-Client-IP`; but when the request carries `X-KO-Client-IP` from the Worker, that value
   is used if (a) `KO_EDGE_SECRET` is set and `X-KO-Client-IP-Sig` is its HMAC-SHA256 of the
   address, or (b) no secret is set and `Fly-Client-IP` is inside Cloudflare's published ranges
   (a checked-in list). Otherwise the socket peer (local runs). IPv6 addresses count per /64.
2. **The Worker** removes any `X-KO-Client-IP` and `X-KO-Client-IP-Sig` a client sent and sets
   `X-KO-Client-IP` from Cloudflare's `CF-Connecting-IP`, signed when its `KO_EDGE_SECRET` is set.
3. **Daily caps in Postgres.** `POST /auth/magic/start` counts every well-formed address
   (hashed) and every client address per UTC day in `signin_counts`. Past
   `KO_SIGNIN_LINKS_PER_ADDRESS_PER_DAY` (default 10) or `KO_SIGNIN_LINKS_PER_IP_PER_DAY`
   (default 100) the answer is the same 202 as success and no mail is sent. A failing count
   store sends nothing. The short in-memory limits stay.
4. **Start check.** The server starts with any one way in: `KO_DEV_TOKEN`, `KO_OIDC_ISSUER`
   or `KO_MAIL_PROVIDER`.
5. **Token box.** `/auth/config` says `dev_tokens: true` only when a dev token exists and
   `KO_DEV_TOKEN_SIGNIN` is `on` (unset: on only when neither mail nor OIDC is configured, so a
   dev-only server keeps its box). The dev token still works as a bearer for operators.
   Failed bearer tokens are limited per client: after 10 in 10 minutes every bearer try from
   that client is 429 `rate_limited` until the window ends.
6. **Personal MCP tokens.** A signed-in person creates (`name`, `days` 1-365, default 90; at
   most 10 live), lists and revokes their own tokens. The token is shown once; only its
   SHA-256 is stored. `/mcp` accepts it as a bearer; no other route does. Deactivation and
   erasure end them; a deactivated person's token is refused even before that.
7. **Audit.** Sign-ins by link and by OIDC are `audit: signin (link|oidc)` with the person as
   actor. Refusals are `audit: signin_refused (<code>…)` by the system, at most 10 per tenant per
   10 minutes (the next entry says how many were not recorded); a refusal with no workspace
   (a bad link, a bad token) goes to the server's own workspace. Token creation and revocation
   are audited. When an admin makes a sign-in link for someone, the entry names the person and
   the person is told by email when mail is configured. No address is logged or audited.

## Acceptance tests

- `crates/api/tests/signin_limits.rs`: `fly_client_ip_is_the_client_when_trusted`,
  `the_worker_header_counts_only_from_cloudflare`, `the_worker_header_with_a_secret_needs_the_signature`,
  `one_client_over_the_limit_does_not_block_another`, `the_daily_address_cap_sends_nothing_and_looks_the_same`,
  `the_daily_ip_cap_sends_nothing_and_looks_the_same`, `a_failing_count_store_sends_nothing`,
  `the_token_box_is_advertised_only_when_allowed`, `wrong_bearer_tokens_are_limited_per_client`,
  `mcp_accepts_a_personal_token_and_nothing_else_does`, `personal_tokens_are_listed_revoked_and_end_with_the_person`,
  `sign_ins_and_refusals_are_in_the_audit_ledger`, `refusals_in_the_ledger_are_throttled`,
  `an_admin_link_is_audited_and_the_member_is_told`, `cloudflare_ranges_parse_and_match`.
- `crates/api/src/main.rs` unit test `mail_alone_is_a_way_in`.
- `crates/control-pg/tests/signin_limits.rs` (Postgres): counts per kind, key and day survive a
  new pool; tokens hashed, found, expired, revoked, capped.
- `deploy/cloudflare/test/client-ip.test.mjs`: the header is set from `CF-Connecting-IP`, a
  client's own is dropped, the signature matches the server's.
- `apps/ui/tests/signin.test.mjs`: dev token sign-in against the mock still works; with the
  token box off only the email form shows; Settings creates, shows once and revokes an MCP token;
  an eleventh token is refused in plain words.
- Changed expectation (not this spec's file): `crates/api/tests/magic_links.rs`
  `at_most_five_live_tokens_an_address` asserted that no mail at all went out after five admin
  links; with rule 7 each admin link now sends the member a notice (no link in it), so the
  assertion becomes "no sign-in link mail". Left for the lead to change.

Settings content is clipped under its tabs (`overflow-hidden`): a page pulls itself up under the
top bar and was covering the Settings tabs, so no tab could be pressed.

## Out of scope

Turnstile or a WAF rule, a global hourly mail budget, refusing admin links for admins, marking
sessions opened by an admin link, session listing (gap 13), `session.ts` fallbacks (gap 7).
