# ko-belief

Claim belief scoring: deterministic log-odds updates from evidence.

Read the root `AGENTS.md` first. Specs: `docs/specs/0007-belief-scoring.md` (pure scoring) and `docs/specs/0011-belief-engine.md` (`engine` module).

## Invariants

- Pure functions only: no storage, no async, no clock. Callers pass `now`.
- Output is order independent: every sum runs over a canonically sorted list (`f64::total_cmp`).
- Same-origin evidence is discounted geometrically in order of strength (`discount^k`).
- No NaN or infinity can come out: non-finite inputs and config values are clamped or replaced
  by defaults. Probabilities are clamped to [0.01, 0.99], reliabilities to [0.05, 0.95].
- Resolution is never decayed. Assertion evidence decays with the claim's half-life, or the
  config default if the claim's own is missing or invalid.
- `Reliability` repairs non-finite or non-positive alpha/beta to 1 when read.

## Engine (`engine` module)

- Every method goes through `Graph::system_store(ctx)`; non-system ctx fails with `Graph(NotSystem)`.
- Reads and writes pin the branch head once per call and commit with that expected head.
- `Reliability` nodes carry label `internal`, so no non-system view can read them. Node id is
  `reliability_node_id(person, area)` (UUID v5). `applied_conflicts` makes learning idempotent per
  (person, area, conflict).
- `recompute` is one pass over stored beliefs (no fixed point); only changes above 1e-9 are written.
- Most recent resolved conflict listing a claim decides its resolution; a winner-less latest one means none.

## Commands

    cargo test -p ko-belief
    cargo clippy -p ko-belief --all-targets -- -D warnings
