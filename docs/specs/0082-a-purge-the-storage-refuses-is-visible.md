# 0082: A purge the storage server cannot do safely is visible to an admin

- **Wave:** 36
- **Crates:** `ko-store` (only if a typed error is needed), `ko-worker`, `ko-api`, the backend in `backends/omnigraph`
- **Depends on:** 0078
- **Plan reference:** `docs/adr/0014-erasure-in-raw-storage.md`

## Goal

Spec 0078 found that on an S3 server that does not enforce conditional writes the purge
refuses to run. The admin only sees the erasure stay `pending`, and while the purge is
being retried `GET /v1/admin/erasures` took more than five seconds.

## Files you own

`backends/omnigraph/**`, `crates/worker/src/tenant/erasures.rs` and its tests,
`crates/api/src/admin.rs` (erasure handlers only) and `crates/api/tests/erasure*.rs`,
`crates/store/src/**` only to add a typed error variant or trait default (additive),
`scripts/real/s3*`, the AGENTS.md sections of those crates. Report anything else.

## Behaviour

1. A purge refused because the store cannot do it safely is told apart from a purge that
   merely failed: a typed reason, not string matching in the API layer.
2. `GET /v1/admin/erasures` and the erase response show it: the `purge` object gains
   `blocked: "storage_cannot_purge_safely"` (absent otherwise) and stays `pending`
   (`overdue` after the period). No path, bucket name or text in the reason.
3. A blocked purge is not retried in a tight loop: at most once per purge tick per tenant,
   and the server logs one line per tick, as section 6 of `docs/DEPLOY.md` describes.
4. Find why the listing was slow while a purge was failing (measure it; suspect the
   listing waiting on the tenant's writer lock held by the purge attempt, or the probe
   being run per listing) and fix it if the cause is in your lane: the listing must not
   wait for a running or failing purge. If the cause is elsewhere, report it with evidence.
5. `scripts/real/s3.sh` checks the new field against Garage in its refused phase.

## Acceptance tests

- `a_purge_the_store_refuses_as_unsafe_is_reported_blocked`
- `a_blocked_purge_is_tried_once_per_tick`
- `listing_erasures_does_not_wait_for_a_purge`
- `scripts/real/s3.sh` run by you, exit 0, the refused phase showing `blocked`.

## Out of scope

Making Garage enforce conditions. UI changes (report what the UI would need).
