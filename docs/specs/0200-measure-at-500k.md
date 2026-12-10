# 0200 (spike): measure one tenant at 500,000 records

- **Wave:** 110
- **Crates:** none (measurement only)
- **Depends on:** 0192, 0193, 0194
- **Plan reference:** `docs/adr/0016-*.md` (the target)

## Files you own

`docs/spikes/0200-measure-at-500k.md` (new), `spikes/0200-load/**`, `scripts/load/**`
(new files only; do not change existing ones).

## Question

ADR 0016's target is one tenant with 5,000 people and 500,000 records: peak 50 saves a
second each stored within 60 s, search and open under 300 ms p95. Everything so far was
measured at 3,000 to 30,000 records. What happens at 500,000 on this machine, with the
Postgres store, after 0192 to 0194?

## What to do

1. Reuse the 0181/0192 load tooling. Seed one tenant to 500,000 records with the mock
   model (no live model calls), in stages (30,000, 100,000, 250,000, 500,000). If disk
   or time stops you before 500,000, stop at the largest stage reached and say so;
   never guess the rest. Check free disk before every stage (`df -h /`): stop if under
   6 GB.
2. At each stage measure: search p50/p95, open p50/p95, Files list and content search
   p95, save-to-stored time at 10, 25 and 50 saves a second for two minutes each, lane
   time per save, Postgres size, index size on disk, server memory.
3. At the largest stage: one person erase with the stepwise scrub (0193): wall time,
   longest read and commit wait.
4. Report in `docs/spikes/0200-measure-at-500k.md`: a table per measure by stage, what
   meets the ADR 0016 numbers and what does not, where the knee is, and the three
   changes that would move it most, each with evidence from the run. This machine is a
   shared build container, not production hardware: say what that does and does not
   let us conclude.

Clean up: drop your databases, delete your data under `/var/tmp`, empty
`/var/tmp/ko-pg/log`. No code changes outside your files; if a bug blocks the run,
report it with a reproduction instead of fixing it.

## Acceptance

The report exists with measured numbers only, and `scripts/adlc lane 0200 --owned-only`
passes.
