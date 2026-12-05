# ADR 0013: Interview replies and completion are worked on the queue

- **Status:** accepted
- **Date:** 2026-12-03
- **Spec:** 0062

## Context

`POST /v1/interviews/{id}/reply` and `/complete` did their model work inside the HTTP request.
Two parts of that work were slow:

- `reply`: `Sessions::reply` stores the person's words, then asks the model for the next
  question. On glm-5.4 that call alone can take most of a minute.
- `complete`: `TenantRuntime::complete_interview` already queued `Job::Ingest` (extraction,
  conflict checks, belief scoring, pack refresh), so the work was a job. But the API ran the
  queue to idle before answering (`routes::settle`, the "inline worker"), so the request
  lasted as long as the ingest. Two of three real-model runs passed the client's 300 s limit
  (`evals/results/20261203T1[45]*zai-glm-5.4-run[12].json`, "step 2: interview
  TimeoutError"). The work was not lost, but the client could not know.

## Decision

1. `reply` and `complete` return as soon as the person's words are stored and the work is
   queued: **202** with the interview and a `work` object
   `{ "state": "queued" | "running" | "done" | "failed", "pending": n, "error": null }`.
   When nothing slow is left they return 200 with `state: "done"`.
2. `GET /v1/interviews/{id}` carries the same `work` object and the transcript, so a client
   polls it. The interviewer's next question is written by the job and appears on the
   interview when ready. A failed job leaves the reply stored; `state` is `failed` with a
   plain message (never provider text) and `POST /v1/interviews/{id}/retry` queues it again.
3. One job kind, `Job::InterviewWork { tenant, interview, person }`, means "work this
   interview's backlog in order". It carries no text. Its state is **derived from the graph**
   rather than counted, which is what makes it idempotent:
   - a reply is *unanswered* when the entry after it in the interview's transcript is not an
     interviewer message. The job answers the first unanswered reply, writes the interviewer
     message right after that reply (pinned to the head it read; on `HeadMoved` it reads again
     and checks again), and repeats. A duplicated or retried job finds nothing unanswered,
     makes no model call and stores nothing.
   - a reply is stored in the request, in order, so a second reply posted while the first is
     being worked is accepted, and is answered after it. The model is shown the transcript only
     up to the reply it answers.
   - `complete` records `complete: true` on the interview (inside the interview node's `work`
     prop, like `paused`), then the job does it after the last unanswered reply: it completes
     the session and runs the ingest of its sources **inside the same job** (the code of
     `Job::Ingest`, shared), so `done` means the knowledge is in. Sources already carrying an
     ingest marker are skipped, so a retry after a failed ingest resumes. Replies after a
     completion request are refused (409).
   - A per-interview lock in the process keeps two workers of one process from doing the same
     step twice. Across processes the pinned write and the re-check keep the transcript
     correct; at worst a model call is wasted.
4. Tenancy and policy checks happen in the request as before (the caller's `TenantCtx`;
   someone else's interview is a 404) and again in the job, which rebuilds the interviewee's
   own ctx from the `person` in the job and applies the same checks before it reads or writes.
   Nothing a job logs contains reply text or provider error text: failures are logged as a
   kind, and the client sees one of two fixed messages.
5. `?wait=seconds` (at most 25, larger values are cut to 25) holds the request until the work
   is `done` or `failed`, or the time passes. Waiters are woken by a counter the runtime bumps
   when a job ends; there is no polling interval.
6. The inline worker (`worker_inline`, used by the dev servers) no longer runs the queue
   inside these two requests: it starts a background drain and the request returns. Other
   hosts run their own workers.

## Consequences

- Clients must poll (or pass `wait`). The UI, the evals harness and the test helpers were
  changed; `backends/omnigraph/tests/restart.rs` posts to both routes without `wait` and
  expects 200, so it needs `?wait=25` (outside spec 0062's lane).
- State is derived, so it survives a restart where the queue does (Postgres): `queued` is
  shown for work with no live job in this process. With the in-memory queue a restart drops
  the job; the person's next reply, or `retry`, queues the backlog again.
- The job writes the interviewer's message itself. `ko-interview` has no entry point that
  stores a reply without asking the model, or asks without storing a reply, so the request
  stores the reply through `Sessions::reply` with a model that declines (the reply is
  committed before the model is called) and the job asks the model with the same prompt.
  The prompt is therefore written in two places until `ko-interview` offers both halves
  (follow-up for that crate).
- The Slack surface and voice route call `Sessions` directly. Slack work already happens
  after the event is acknowledged; the voice route still does its model work in the request
  (speech to text plus a reply) and is not changed by this ADR.

## Alternatives considered

- **Carry the reply text in the job.** Not durable on the in-memory queue, puts words in the
  queue table and its logs, and a retry after the source was stored would store it twice.
- **A separate work node per interview.** More commits on `main` and a second source of truth;
  the transcript already says what is answered.
- **Enqueue `Job::Ingest` from the job and report `done` when the interview completes.** The
  evals and UI then act on knowledge that is not there yet, and `PgJobQueue` cannot list
  unfinished jobs to tell.
- **Retry failed jobs automatically through the queue's three attempts.** The model layer
  already retries transient errors; a job that still fails needs a person to say so.
