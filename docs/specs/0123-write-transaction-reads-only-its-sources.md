# 0123: a write transaction reads only the sources it uses

- **Wave:** 59
- **Crates:** `ko-graph`
- **Depends on:** none
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` (section "The whole server on Postgres, measured", limit 1); `docs/spikes/0122-load-on-the-postgres-store.md` (Limit 1)

## Why

`Tx::start_at` (`crates/graph/src/tx.rs`) lists every `Source` node of the tenant at the
start of every write transaction, to know the labels and scopes of sources a claim may
cite. A save costs 0.2 to 0.3 s on an empty graph and about 9 s at 8,617 records. The
sizing target is 500,000 records.

## Files you own

`crates/graph/src/**`, `crates/graph/tests/**`, `crates/graph/AGENTS.md`. If a caller in
another crate must change, stop and report it; do not edit it.

## Behaviour

1. Starting a write transaction makes no whole-type listing. The number of store calls a
   transaction makes, and the bytes it reads, do not depend on how many Sources (or
   records of any type) the tenant has.
2. The labels and scopes of a cited source are read by id, once per source per
   transaction, and only for sources this transaction did not itself add
   (`add_source` already knows them).
3. The public signatures of `Tx` do not change (`assert_claim` stays synchronous). Other
   agents and crates call them. If the lookup has to move to commit time, then:
   - the claim's labels, scopes and the scope check are computed there with the same
     result as today for every input;
   - `GraphError::UnknownSource` is still returned for a source that does not exist at
     the transaction's head and was not added in it, from `commit` instead of from
     `assert_claim`. List every caller and test in the workspace that depends on the
     error arriving from `assert_claim` (search, do not guess) and say what each needs.
   Another design that meets 1 and 2 with unchanged signatures is acceptable; say why you
   chose it. A cache of all sources per commit does not meet 1 (its cold load and its
   memory grow with the tenant).
4. The source is read at the transaction's head commit, as today: a source another
   writer added after the head was taken is unknown to this transaction.
5. Look for any other read in the write path of `ko-graph` whose cost grows with the
   tenant (in `Tx`, `commit`, the deferred steps, sealing). Fix those inside your lane
   that are the same kind of change; report the rest with file and line. Do not change
   read paths (`View`) in this item.

## Acceptance tests

- A test with a store wrapper that counts calls: on graphs with 10 and with 2,000
  Sources, a transaction that asserts one claim citing one existing source makes the same
  calls, and none of them is `nodes_by_type`. The same for a transaction that adds a
  source and cites it, and for one that only puts a node.
- A claim citing two existing sources with different labels and scopes gets the same
  labels and scopes as before this change (pin the expected values).
- An unknown source is refused with `UnknownSource`, and nothing is committed.
- A source added by another transaction after this one started is unknown to it.
- All existing `ko-graph` tests pass unchanged. If one must change, say which and why.
- `cargo fmt -p ko-graph`, `cargo clippy -p ko-graph --all-targets -- -D warnings`,
  `cargo test -p ko-graph`, and `cargo test` for each workspace crate that calls
  `assert_claim` (list them with their results).

## Out of scope

Read paths, the branch head, the worker, the stores.
