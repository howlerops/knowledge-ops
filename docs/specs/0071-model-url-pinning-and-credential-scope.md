# 0071: A tenant's model URL is pinned to the address that was checked; scope for every source

- **Wave:** 32
- **Crates:** `ko-control`, `ko-models`, `ko-worker`
- **Depends on:** 0064
- **Plan reference:** `docs/PLAN.md` model settings

## Goal

Two gaps recorded in `docs/HANDOFF.md` and `work/done/0064.toml`:

1. DNS rebinding on a tenant-supplied model URL is narrowed, not closed: `GuardedChat`
   (`crates/control/src/hosts.rs`) resolves and checks the host before every call, but the
   HTTP client then resolves the name again itself, so the checked address and the dialled
   address can differ.
2. The limiter's credential scope is detected only for `TenantModels`; a different
   `ModelSource` cannot say whose credential a model set uses, and nothing tests the scope
   at the worker level.

## Files you own

`crates/control/src/hosts.rs`, `crates/models/**`, `crates/worker/src/tenant_models.rs`,
`crates/worker/src/runtime.rs` (the `ModelSource` trait and `FixedModels` only),
`crates/worker/tests/model_scope.rs` (new), the AGENTS.md of those three crates (your
sections). Another worker (0069, 0070) is editing `crates/api`, `crates/slack`, `crates/chat`
and `crates/control-pg` in this tree at the same time.

## Behaviour

1. For a tenant-supplied URL, the connection goes to an address that passed the check for
   this call: the checked addresses are handed to the HTTP client (for example a per-call
   client or resolver override that maps the host to exactly those addresses) so there is
   no second lookup. TLS still verifies the host name. Redirects are not followed to
   another host, or each hop is checked and pinned the same way.
2. The platform's own providers are unchanged (no extra lookups, connection reuse kept).
3. Keep connection reuse where the pinned address is unchanged between calls.
4. `ModelSource` gains a defaulted way to state the credential scope of the set it returns
   for a tenant; `TenantModels` uses it; the limiter takes its scope from it. Existing
   implementors compile unchanged.
5. `KO_ALLOW_PRIVATE_MODEL_HOSTS` behaves as before.

## Acceptance tests

- `the_address_dialled_is_the_address_that_was_checked` (a local listener and a scripted
  resolver whose second answer differs: the request reaches the first address or is
  refused; it never reaches the second)
- `a_redirect_to_a_private_address_is_refused`
- `the_platform_provider_makes_no_extra_lookup`
- `two_tenants_with_their_own_keys_do_not_share_a_limit_and_shared_tenants_take_turns`
  (worker level, fixed clock, no sleeps)
- the existing `dns_rebinding_between_save_and_call_is_caught_on_every_call` still passes.

## Out of scope

The embeddings and speech URLs unless they already go through the same guard (report).
