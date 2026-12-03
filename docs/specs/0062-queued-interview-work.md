# 0062: Interview replies and completion do their model work on the queue

Wave 28. Depends on 0059. Write ADR 0013 (`docs/adr/0013-queued-interview-work.md`) with the
decision below before the code.

## Problem

`POST /v1/interviews/{id}/reply` and `/complete` run extraction, conflict checks and pack
refreshes inside the HTTP request. On glm-5.4 two of three runs had a request pass the
300 s client limit (`evals/results/20261203T1[45]*zai-glm-5.4-run[12].json`, "step 2:
interview TimeoutError"). The work was not lost, but the client could not know.

## Decision

Read `crates/api/src/lib.rs` (the interview handlers), `crates/worker` and
`docs/adr/0011-postgres-job-queue.md` first, and find which parts already run as jobs.

1. `reply` and `complete` return as soon as the person's words are stored durably and the
   work is queued: HTTP 202 with the interview and a `work` object
   `{ "state": "queued" | "running" | "done" | "failed", "pending": n, "error": null }`.
   When nothing slow is needed they may still return 200 with `state: "done"`.
2. `GET /v1/interviews/{id}` carries the same `work` object, so a client polls it. The
   interviewer's next question is produced by the job and appears on the interview when
   ready. A failed job leaves the reply stored, `state: "failed"` with a plain message,
   and `POST /v1/interviews/{id}/retry` queues it again. Jobs are idempotent: a retried or
   duplicated job stores nothing twice.
3. Order is kept: a second reply posted while the first is still being worked is accepted
   and worked after it; `complete` is worked after all replies.
4. Tenancy and policy checks happen in the request, as now, and again in the job with the
   same `TenantCtx`. Nothing a job logs contains the reply text.
5. A query parameter `?wait=seconds` (at most 25) lets a simple client hold the request
   until the work is done or the time passes; the answer is then 200 or 202 as above.

## Clients

- `apps/ui`: after a reply the interview screen shows the reply at once, a working state,
  then the next question; a failed state with a retry button. The toolchain is in scratch:
  `HOME=$S/nsh-spike/home PATH=$PATH:$S/nsh-spike/src/nsh/target/release` with
  `S=/tmp/claude-0/-home-user-knowledge-ops/70d0a72b-51db-5108-9036-3b03faf4057c/scratchpad`;
  read `apps/ui/AGENTS.md` and `docs/adr/0008-ui-build-notes.md`. Both suites must pass
  (`node tests/run.mjs`, `node tests/run-real.mjs`); add tests for working, done, failed
  and retry.
- `evals/run.py`: `step_interview` polls until `done` (overall limit 30 minutes per
  interview, reported as a failed step with the state if passed). Keep
  `python3 evals/run.py --self-test` passing; its fake server must speak the new shape.
- The Slack surface and any other caller of these two handlers inside the workspace keep
  working; list each caller you found and what you did with it.

## Tests

API tests with the scripted model: 202 then done; order of two quick replies; a failing
model gives `failed`, the reply is still there, retry succeeds; a duplicated job stores
nothing twice; another tenant cannot read the work state; `wait`.

## Verify on the real model

One `long_interview` run on glm-5.4 (`KO_PROVIDER=openai
KO_OPENAI_BASE_URL=https://api.z.ai/api/coding/paas/v4`; OpenAI has no credit), own server
copy, ports 8780 to 8789: no request longer than 30 s; report the longest.

## Files you own

`crates/api/**`, `crates/worker/**`, `crates/slack/**` (only for callers), `apps/ui/**`,
`evals/run.py`, `evals/README.md`, `docs/adr/0013-queued-interview-work.md`,
`crates/control/**` and `crates/control-pg/**` only if a job kind must be added there.
Not `crates/interview/**` (worker60 is in it): if you need a change there, report it.

## Acceptance

`./scripts/check.sh` passes apart from the ledger line; both UI suites pass. Report as
usual.
