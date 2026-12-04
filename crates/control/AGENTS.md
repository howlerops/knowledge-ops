# ko-control

Tenant registry, provisioning, metering. CLOSED.

Read the root `AGENTS.md` first. The spec for this crate is in `docs/specs/` (see `docs/LEDGER.md`
for which one). Invariants and commands specific to this crate are added below by the agent that
implements it.

## Commands

    cargo test -p ko-control
    cargo clippy -p ko-control --all-targets -- -D warnings

## Invariants

- Tenant status gates access: `tenant_ctx` and `by_email` return a context or match only `Active` tenants.
- Slugs match `^[a-z0-9][a-z0-9-]{1,62}$`; domains are stored lowercase and map to at most one tenant.
- `ModelSecrets` never derives `Debug` (hand-redacted) or `Serialize`; `ModelConfig` holds no secrets.
- Regulated tenants are checked by `ModelSet::validate`; the config's `self_hosted`/`covered_by_agreement` flags are applied before the check.
- `MeteredChat` records usage only after a successful call; `Meter::totals` uses `[from, to)` and never mixes tenants.
- Storage is in-memory (`MemoryRegistry`, `MemoryMeter`); clones share state.
- `FileRegistry` (spec 0030) keeps the registry in one JSON file (a list of tenants, sorted by
  slug). Both registries share one rule set, `TenantTable` in `tenant.rs`: change the rules there,
  never in one backend. Each mutation is applied to a copy, written atomically (temp file `<path>.tmp`
  in the same directory, fsync, rename), and only then published in memory, so a failed write changes
  nothing. A missing file is empty; an unreadable, malformed or rule-breaking file is
  `ControlError::Backend` and is never overwritten. One process per file.

## Tenant model settings, secrets and base-URL rules (spec 0038)

- `TenantModelSettings { provider, preset, updated_at, updated_by }` is stored by the registry
  (`TenantRegistry::model_settings` / `set_model_settings`; both registries share
  `TenantTable`). The trait methods have defaults (none / refuse) so other registries compile.
  `FileRegistry` now writes `{ "tenants": [..], "model_settings": [{ "tenant", "settings" }] }`
  and still reads the old bare list of tenants (no settings).
- Keys never go in the registry or the graph: `SecretStore` (`put/get/delete/exists`, tenant
  scoped, no `Debug`/`Serialize` of values, `CHAT_API_KEY` is the name used). `MemorySecrets`
  (dev, tests) and `EnvSecrets` (read-only, one tenant, `<PREFIX>_<NAME>`). A production
  (KMS-backed) store is a later spec.
- `hosts.rs`: `check_base_url` (save time, no DNS) and `check_resolved[_with]` (call time, every
  resolved address). Only http(s), no credentials in the URL, `https` unless a self-hosted
  endpoint on a private host. Link-local (169.254/16 incl. the cloud metadata address, fe80::/10),
  unspecified, multicast, reserved and documentation ranges are never allowed, even with the
  operator flag. Loopback, private (10/8, 172.16/12, 192.168/16, 100.64/10, fc00::/7) and the
  names `localhost`, `*.localhost`, `*.local`, `*.internal` need a self-hosted endpoint **and**
  `HostPolicy { allow_private: true }` (`KO_ALLOW_PRIVATE_MODEL_HOSTS=1`, `HostPolicy::from_env`).
  IPv6 forms that embed IPv4 (mapped, compatible, NAT64, 6to4) are judged as the IPv4 address.
- `build_tenant_models` = `build_models` (regulated check) + base-URL check + `GuardedChat` (spec 0071).
  `GuardedChat` resolves the host once per call (`resolve_checked_with`, every address checked) and
  calls `ChatModel::chat_pinned` with exactly those addresses; `OpenAiCompatChat` maps the URL's host
  to them in a per-address-set client (no second lookup, TLS still verifies the name), follows no
  redirect (a 3xx is `NotPermitted`) and ignores `HTTPS_PROXY` (a proxy would resolve the name
  itself). An address-literal URL does no lookup but also gets the no-redirect client. A provider
  that cannot pin (default `chat_pinned`) is refused, never called unpinned. Remaining gap: the
  check and the dial are two steps on one resolver answer, so a rebinding between them cannot
  matter, but the *answer itself* is only as good as the resolver (a hostile resolver is out of
  scope). Embeddings and speech clients are platform-configured and not behind this guard; tenant
  settings hold a chat provider only.

## Tenant model egress (spec 0076)

`TenantEgress` (`hosts.rs`): `Direct` (default: pinned to the checked address, no proxy) or
`Proxy` (`KO_TENANT_MODEL_EGRESS=proxy`: through `HTTPS_PROXY`, which resolves the name again, so
no pin; the address check still runs before every call). `GuardedChat::new` reads the environment
(`TenantEgress::from_env`, unusable values fall back to direct; `ko-api` refuses to start with
them); tests use `with_egress`. A host in `NO_PROXY` stays pinned and direct. Never set process
environment variables in tests.
