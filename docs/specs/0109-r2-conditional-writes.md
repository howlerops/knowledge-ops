# 0109: The persistent store on Cloudflare R2 (measurement)

- **Wave:** 50
- **Crates:** none (measurement; scripts and a report)
- **Depends on:** 0078, 0092
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` (Decision 2 precondition)

## Files you own

`scripts/real/r2*`, `docs/spikes/0109-r2-conditional-writes.md`. No product code. If a
product change is needed, report it; do not make it.

## Goal

Everything on object storage has been tested on Garage (which ignores conditional writes)
and LocalStack only. Read replicas and the erasure pointer depend on the bucket enforcing
`If-None-Match` and `If-Match`. The owner has provided a Cloudflare account. Find out, on
real R2, whether the guarantees hold and what a commit and a read cost there.

## Access and hard rules

- Environment variables `CLOUDFLARE_API_TOKEN` and `CLOUDFLARE_ACCOUNT_ID` are set. Never
  print, echo, log or write either value, or anything derived from the token, to a file in
  the repository, the report or your final message. Mask the account id in output.
- S3 endpoint: `https://<account id>.r2.cloudflarestorage.com`, region `auto`. S3
  credentials for an account API token: access key id = the token's `id` from
  `GET /client/v4/accounts/<account id>/tokens/verify`; secret = the SHA-256 hex digest of
  the token value. Set them per command; do not use the `AWS_*` values already in the
  environment and do not export yours into shared files.
- Create one bucket named `ko-fencing-test` and work only in it. The account holds other
  buckets: never read, list the contents of, write or delete them. At the end delete every
  object you wrote and the bucket, and show the bucket list no longer contains it.
- Outbound HTTPS goes through the session's proxy with its own CA bundle
  (`/root/.ccr/README.md`). Never disable TLS verification, never copy the proxy's address
  or credentials into another program's configuration beyond the standard proxy variables
  already set. If the server's S3 client cannot reach R2 through it, stop and report
  exactly what failed; that is a finding.
- Keep the data small (under 200 MB in total) and the run short.

## What to measure

1. The probe of `scripts/real/s3.sh` (conditional PUT on new, existing, stale and current
   ETag) against R2, directly.
2. `scripts/real/s3.sh`'s flow against R2 with the default guard on (no
   `KO_S3_ALLOW_UNCONDITIONAL_POINTER`): store, ask (Z.ai through the session, as the
   script does), restart, erase, purge, scan every object for the erased text.
3. **Fencing:** two server processes on the same tenant prefix writing at once. Is every
   acknowledged write present afterwards, and is one writer refused? State exactly what
   happened; this is the question read replicas depend on.
4. Request counts and wall time on R2 for: a cold open, one commit, a warm read, the first
   read after a commit, at 500 and 5,000 items (`tests/read_cost_at_size.rs` or
   `scripts/real/s3_size.sh` adapted). Wall times are real network times here; say so.

## Report

`docs/spikes/0109-r2-conditional-writes.md`: what was run, results per point, what was not
run and why, and a plain yes or no on "R2 enforces what the single-writer guarantee
needs". No secrets, no account id.
