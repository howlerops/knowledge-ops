# 0087: The purge on an S3 server that enforces conditional writes

- **Wave:** 38
- **Crates:** the backend in `backends/omnigraph`
- **Depends on:** 0078, 0086

## Goal

Garage ignores `If-None-Match` and `If-Match`, so the purge's pointer swap has only ever
run protected on the engine's simulated bucket. Run it against a real S3 server that
enforces them (MinIO, in CI), including two purgers racing.

## Files you own

`backends/omnigraph/tests/real_s3.rs`, `backends/omnigraph/AGENTS.md` (one section),
`.github/workflows/s3.yml` (written by the lead).

## Behaviour

1. `tests/real_s3.rs` runs only when `KO_TEST_S3_URI` (`s3://bucket/prefix`) is set, with
   the engine's `AWS_*` variables; otherwise each test returns at once and says so on
   stderr. Each test uses its own random prefix under the URI and removes it afterwards.
2. Tests, all through the public `OmnigraphStore` API with the default configuration (no
   `allow_unconditional_pointer`):
   - the store opens a tenant, writes, and a second store value on the same root reads it;
   - `purge_blocked` answers `None` (the server enforces both conditions);
   - an erased text is purged and no object under the tenant prefix contains it (list and
     read the objects through the engine's storage adapter or `object_store`);
   - two store values on the same root purge the same tenant at the same time: exactly
     one swap wins, the other reports a clean error or finds nothing to do, the pointer
     names one complete generation, and the graph reads correctly afterwards from a third
     store value; no generation is left half-deleted;
   - read cost: repeated reads at one commit do not grow in requests (reuse the counter of
     `tests/read_cost.rs` if it works on a real bucket; otherwise time them).
3. Against a server that does not enforce conditions the `purge_blocked` test fails with a
   message that says so (that is correct: the test is for enforcing servers).
4. `.github/workflows/s3.yml` starts MinIO on the runner, creates a bucket, and runs
   `cargo test --test real_s3` from `backends/omnigraph`.

## Acceptance tests

The tests above, green in the `s3` workflow against MinIO. Locally they must compile,
skip cleanly without the variable, and be tried against Garage (where the
`purge_blocked` test is expected to fail and the others to be reported as they fall).

## Out of scope

AWS S3 and R2 accounts.
