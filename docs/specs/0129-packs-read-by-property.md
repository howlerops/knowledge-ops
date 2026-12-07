# 0129: pack building and pack lookup read by property

- **Wave:** 63
- **Crates:** `ko-packs`
- **Depends on:** 0128 (and builds on 0125)
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` ("After the first fix"); `work/done/0125.toml`

## Files you own

`crates/packs/src/**`, `crates/packs/tests/**`, `crates/packs/AGENTS.md`.

## Path

What 0125 left (`crates/packs/AGENTS.md` has its notes): the candidate claims and the
conflicts in `select` (`build.rs`), `best_pack` (the ask path lists every Pack per
target), and `stale_after` in `stale.rs` (lists every Pack to find Goal packs).

## Rule for this item

`Store::nodes_by_prop(ctx, at, ty, key, value)` now exists (spec 0128,
`crates/store/AGENTS.md`): nodes of a type whose top-level property equals a scalar
value, or whose array property contains it; exact JSON equality; indexed on Postgres.
Use it, reads by id and edge traversals so that the path below no longer lists a whole
type whose count grows with use (Claim, Conflict, Pack, Source, Question, Person, Topic,
entities, Thread, Message), and makes no `Store::diff`.

The results must be the same as today for every input: this is a cost change, not a
behaviour change. Look at how the property is really stored (the JSON of the node, not
the Rust field name) before you query by it; where today's match is not an exact match on
a stored top-level property (case-folded names, nested fields, labels and scopes, which
are not props), do not approximate: either keep the listing and report it with file and
line and what would be needed, or, if it is inside your lane, store a normalised
top-level property alongside and say how nodes written before are handled (they must
still be found: no silent loss). Public signatures do not change; you may add to them.
Do not edit `ko-store`, `ko-store-pg` or any crate outside your lane.

## Acceptance tests (in addition to those named below)

- A store wrapper that counts calls (`crates/graph/tests/write_reads.rs` has one): the
  path makes the same calls on a tenant with 10 unrelated records of the listed types as
  on one with 2,000, and none is `diff` or a whole-type listing of a growing type, except
  the steps you report as left.
- Every existing test of the crate passes unchanged. If one must change, say which and
  why. Do not weaken a test.
- `cargo fmt -p`, `cargo clippy -p .. --all-targets -- -D warnings`, `cargo test -p` for
  the crate and for each crate that depends on the changed functions (list them with
  results; `ko-api` and `ko-worker` without `KO_TEST_DATABASE_URL`).

- `best_pack` returns the same pack as before for every target kind, including a pack
  whose profile is no longer produced by `profiles()`: pin it.

## Out of scope

Callers in other crates.
