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
