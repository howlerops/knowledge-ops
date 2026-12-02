# ko-belief

Claim belief scoring: deterministic log-odds updates from evidence.

Read the root `AGENTS.md` first. The spec for this crate is `docs/specs/0007-belief-scoring.md`.

## Invariants

- Pure functions only: no storage, no async, no clock. Callers pass `now`.
- Output is order independent: every sum runs over a canonically sorted list (`f64::total_cmp`).
- Same-origin evidence is discounted geometrically in order of strength (`discount^k`).
- No NaN or infinity can come out: non-finite inputs and config values are clamped or replaced
  by defaults. Probabilities are clamped to [0.01, 0.99], reliabilities to [0.05, 0.95].
- Resolution is never decayed. Assertion evidence decays with the claim's half-life, or the
  config default if the claim's own is missing or invalid.
- `Reliability` repairs non-finite or non-positive alpha/beta to 1 when read.

## Commands

    cargo test -p ko-belief
    cargo clippy -p ko-belief --all-targets -- -D warnings
