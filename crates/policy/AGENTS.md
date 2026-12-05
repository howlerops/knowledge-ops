# ko-policy

Cedar authorization, sensitivity labels, `Authorized<T>`. Spec: `docs/specs/0005-policy.md`.

## Invariants

- Check order in `Authorizer::decide_inner`: system, label clearance, personal scope, unknown
  scope (fail closed), then Cedar. Clearance and scope are Rust checks that run before Cedar;
  no Cedar policy (even a blanket `permit`) can weaken them.
- `PersonPrivate(p)`: only `p`, any action, admins/managers excluded. `PersonProfile(p)`: Read
  by `p` or anyone with `p` in `reports`; other actions only `p`. Tenant/Team/Entity never deny.
- `Authorized<T>` fields are private; only `Authorizer` methods and `try_map` build one. Doc
  tests in `lib.rs` are `compile_fail` checks of this.
- Any Cedar construction or evaluation error (including policy eval errors) denies
  (`NoPolicyPermits`). Cedar `forbid` wins over `permit`.
- Deterministic, no I/O. Default policies live in `DEFAULT_POLICIES` (lib.rs).

## Cedar entity model

- Principal `User::"<person uuid | anonymous>"`: attrs `roles: Set<String>`, `teams: Set<String>`;
  parents `Role::"<name>"` per role.
- Action `Action::"<Action::as_str()>"` (Read, Write, Merge, ManageOntology, ManagePolicy,
  ConductInterview, ApproveInterview, ResolveConflict, RunSkill, ManageSkill, Erase, Admin).
- Resource `Resource::"resource"`: attrs `ty: String` (node type), `labels: Set<String>`.
- Example: `forbid (principal, action == Action::"Read", resource)
  when { resource.ty == "Deal" && !principal.roles.contains("sales") };`

## Commands

    cargo test -p ko-policy
    cargo clippy -p ko-policy --all-targets -- -D warnings

## Additions (spec 0032)

- Hard rule: a resource in a `ScopeKind::People(set)` scope may be acted on, for any action,
  only by a principal whose person is in the set. Like `PersonPrivate`, no role, clearance or
  Cedar policy overrides it; system passes; with several restrictive scopes all must pass.
