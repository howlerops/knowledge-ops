# 0076: Tenant-supplied model URLs where a proxy is the only way out

- **Wave:** 34
- **Crates:** `ko-models`, `ko-control`, `ko-api`
- **Depends on:** 0071
- **Plan reference:** `docs/DEPLOY.md` model settings

## Goal

Since spec 0071 a tenant's own model URL is dialled at the address that was checked, and
those calls do not use `HTTPS_PROXY`. In a cluster whose only egress is a proxy (common),
every tenant-supplied model therefore fails. After this spec such a deployment works
without reopening the rebinding gap.

## Files you own

`crates/models/**`, `crates/control/src/hosts.rs`, `crates/api/src/config.rs`,
`crates/api/src/model_settings.rs`, `docs/DEPLOY.md` (the settings table rows you add and
the row for `KO_ALLOW_PRIVATE_MODEL_HOSTS`), `deploy/helm/**` and `deploy/compose.yaml`
(passthrough of the new setting only), the AGENTS.md of those crates (your sections).

## Behaviour

1. Preferred: when a proxy is configured, a pinned call goes through it with
   `CONNECT <checked-ip>:<port>` and TLS to the URL's host name inside the tunnel (SNI and
   certificate check against the name), so the proxy does no lookup and the pin holds.
   Plain-HTTP tenant URLs through a proxy are refused.
2. If the HTTP client cannot do (1) without `unsafe` or a fork, do not fake it. Offer an
   explicit operator setting instead (`KO_TENANT_MODEL_EGRESS=direct|proxy`, default
   `direct`): with `proxy`, tenant calls use the proxy by name, the address check still
   runs before every call, and the documentation states plainly that the proxy must itself
   refuse private and link-local destinations because the name is resolved again there.
   Say in the report which of (1) and (2) was built and why.
3. `NO_PROXY` is honoured as for platform calls. Redirects stay refused.
4. With no proxy configured nothing changes; all 0071 tests pass unchanged.
5. A failure caused by "direct egress is not possible" reads as such in the model settings
   test (`POST` test endpoint) instead of a bare connection error.

## Acceptance tests

Loopback only: a small CONNECT proxy written in the test.

- `a_pinned_call_through_a_proxy_connects_to_the_checked_address` (or, for option 2,
  `with_proxy_egress_the_call_goes_through_the_proxy_and_the_check_still_runs`)
- `a_plain_http_tenant_url_is_refused_through_a_proxy`
- `without_a_proxy_nothing_changes`
- `the_settings_test_says_when_direct_egress_is_not_possible`

## Out of scope

Proxy authentication beyond what the client already supports. Embeddings and speech.
