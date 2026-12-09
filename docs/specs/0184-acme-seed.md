# 0184 (tooling): seed a demo company, "Acme Inc."

- **Wave:** 105
- **Crates:** none
- **Depends on:** none open
- **Plan reference:** owner request 2026-12-09: "seed it with a bunch of interesting data for a fake company that does B2B SaaS called Acme Inc."

## Files you own

`scripts/seed/**` (new), `docs/SEED.md` (new).

## What to build

A seed that fills a running server, through its public HTTP API only, with a believable
B2B SaaS company so that every screen of the app has something interesting on it.

1. **`scripts/seed/seed.py`** (Python 3 standard library only). `--url` (the server) and the
   token from the environment variable `KO_SEED_TOKEN` (never from an argument, never
   printed, never written to a file). `--dry-run` prints what would be sent (no secrets).
   `--only <group>` and `--limit N` to run a part. It paces itself (a `--rate` of saves a
   second, default about 1, because every save costs real model calls on the server and
   the lane keeps up to a few a second), waits for the server's jobs to finish between
   groups where the API lets it see that, retries 409/429/5xx with back-off, and is safe to
   run twice: it records what it created (in a local state file given by `--state`, default
   under the system temp directory, never in the repository) and, where the API allows,
   recognises its own earlier items so that a second run adds nothing. It ends with a
   summary: counts by kind, failures, and how long it took.
2. **The content, as data files under `scripts/seed/acme/`** (Markdown, CSV, JSON; text
   only, nothing binary generated at run time except what the script derives from them),
   written by you, original, with invented names of people and customers (no real
   companies or people, no real e-mail domains other than `acme.example` and
   `*.example`). Acme Inc. sells a B2B SaaS product (pick one concrete product and stick
   to it: for example workflow automation for finance teams), about 120 people, founded
   2019, Series B. Make it specific and internally consistent, with dates over the last
   18 months. At least:
   - a company fact sheet, the org (teams, about 25 named people with roles and who
     reports to whom), and goals for the year with owners;
   - product: plans and pricing (with one price change over time), the roadmap for two
     quarters, release notes for six releases, the architecture in a page, the SLA and
     support tiers;
   - go to market: the ideal customer profile, a sales playbook, three competitor battle
     cards, twelve customers with segment, plan, ARR, renewal date and health (CSV), four
     customer call notes, two win/loss reviews;
   - operations: onboarding guide, security and data-retention policy, the incident process
     and three postmortems, on-call rota rules, the expense and travel policy, hiring
     process, a quarterly business review with numbers;
   - about 150 short saves, as people would type them in chat ("Decided in pricing review:
     ..."), attributed across the people where the API lets a save carry an author or
     where separate people can be created, spread over the topics above;
   - **on purpose, things the product exists to surface**: at least eight contradictions
     between sources (the SLA says 99.9 in one place and 99.95 in another; two different
     renewal dates for one customer; an old and a new price; who owns a goal; the data
     retention period), each listed in `scripts/seed/acme/EXPECTED.md` with the two
     sources, so a reader can check the Conflicts screen against it; at least six facts
     that changed over time (superseded, not contradictory); at least ten open questions
     nobody has answered; a few private notes that must stay private to their author; and
     a handful of chat threads with follow-up questions that have good answers in the data.
3. **Find out what the API offers before designing the groups**: read `crates/api/src/routes.rs`
   and the route modules, `docs/` and the UI's `apps/ui/src/api/client.ts`. Use what
   exists: saves, files (upload the documents as files where that gives the Files screen
   content, with a mix of placements: company, team, personal), people and teams if they
   can be created through the API with the dev token, goals, interviews, questions,
   threads, sharing. Where something cannot be created through the API (for example
   people, when only a dev token exists), say so in `docs/SEED.md` and seed what can be.
   Do not add or change any server code.
4. **`docs/SEED.md`**: how to run it against a local server and against a deployment, what
   it creates, what it costs (number of saves and files, an estimate of model calls and
   time at the default rate, measured on your local run), how to check the result (the
   EXPECTED list), and that there is no "unseed": the way to remove it is the product's
   own erase, or a fresh database.

## Testing

- Run the whole seed against a local `ko-server` on Postgres (database name starting
  `ko_seed`, port 39800-39899) with the stub or scripted model the load harness and API
  examples use (`scripts/load/README.md`, `crates/api/examples`): every request succeeds, a
  second run adds nothing, the summary is right.
- Run a small part (`--limit` so that it is at most 40 saves and 5 files) against a local
  server using the real model through this sandbox's proxy for `api.z.ai`
  (`KO_PROVIDER=openai`, `KO_OPENAI_BASE_URL=https://api.z.ai/api/coding/paas/v4`,
  `KO_MODEL=glm-5.4`, `KO_MODEL_THINKING=off`, a dummy `OPENAI_API_KEY` value: the proxy
  supplies the real one; never look for or print a real key). This costs the owner real
  usage: keep to the cap, and report the number of model calls made. Then look at what
  the server made of it: claims extracted, at least one of the planted contradictions in
  that part detected as a conflict, an ask answered with a citation. Report what you saw,
  including what did not work.
- Do not run it against any deployed server: the lead does that.

## Limits

Only your owned paths change. No git state changes. `CARGO_INCREMENTAL=0`; no `cargo clean`;
nothing deleted under `target/`. Another worker is building in this repository at the same
time (spec 0183, `crates/api` and `apps/ui`): builds may wait on the cargo lock; wait. If
`target/release/ko-server` exists, do not assume it is a clean build (a spike left a patched
one): build your own with `cargo build --release -p ko-api --bin ko-server`. Kill only your
own processes; drop your databases; leave nothing running.
