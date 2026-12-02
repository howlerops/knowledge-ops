# ko-kernel

Kernel ontology types, ids, TenantCtx. The shared contract; depends on nothing internal.

Read the root `AGENTS.md` first. The spec for this crate is in `docs/specs/` (see `docs/LEDGER.md`
for which one). Invariants and commands specific to this crate are added below by the agent that
implements it.

## Commands

    cargo test -p ko-kernel
    cargo clippy -p ko-kernel --all-targets -- -D warnings

## Invariants

- Pure data: no I/O, no async, no storage, no internal dependencies. Deps: serde, serde_json,
  thiserror, uuid, chrono only.
- Ids are `Copy` UUID newtypes serialised as plain UUID strings; typed id <-> `NodeId` keeps the UUID.
- `Label` and `BranchName` validate on construction and on deserialisation (`try_from = "String"`).
- `LogOdds` is always within `[-MAX_ABS, MAX_ABS]` (also on deserialisation); NaN becomes 0.
- `Record<T>` <-> `Node`: `id` lives in `Node.id`, never in `props`; `from_node` checks `ty` first.
  Every kernel struct must serialise to a JSON object with an `id` field.
- JSON is deterministic: `Props` is a `BTreeMap` and `serde_json` must NOT enable
  `preserve_order` (anywhere in the workspace) or byte-identical output breaks. Serialisation of
  `Node`/`Edge` props is canonical (sorted keys at every depth) regardless of `preserve_order`;
  use `canonical_json` (not `serde_json::to_string`) when hashing or comparing bytes.
- `TenantCtx` fields are private; `principal_person` is `Some` only for `Person` and `Agent`.
- Adding a kernel type: add the struct, `kernel_type!(Name)`, an id if needed, an entry in
  `KERNEL_TYPES`, and a case in `tests/record_roundtrip.rs` and `tests/kernel_constants.rs`.
- Spec 0001 says `KERNEL_TYPES` has 15 entries but defines 14 node structs; this crate has 14
  (Resolution is nested in Conflict, not a node). Resolve in the spec before adding a 15th.
- Test files allow `clippy::unwrap_used`; library code must not use `unwrap`/`expect`.

## Additions (spec 0032)

- `ScopeKind::People(BTreeSet<PersonId>)`: a private scope shared by an explicit set of people.
