# Seeding a server with Acme Inc.

`scripts/seed/seed.py` fills a running server with a fictional B2B SaaS company, "Acme Inc.",
through the public HTTP API only (Python 3 standard library). Content lives in
`scripts/seed/acme/`. All people and customers are invented; domains are `acme.example` and
other `.example` names. Real vendor names (NetSuite, AWS and so on) appear only as integrations.

## Run it

The token comes only from the environment and is never printed or written:

    export KO_SEED_TOKEN=...           # the server's dev token or an admin token
    python3 scripts/seed/seed.py --url http://127.0.0.1:8080

A local server needs Postgres, `KO_DEV_TOKEN`, and OIDC settings (`KO_OIDC_ISSUER`,
`KO_OIDC_CLIENT_ID`, `KO_OIDC_CLIENT_SECRET`, `KO_PUBLIC_URL`; the issuer need not be reachable)
so the people group can use SCIM. Set `KO_DEV_TENANT_NAME="Acme Inc."` to name the tenant.

Options: `--only people,files,...`, `--skip`, `--limit N`, `--sample` (small set for a real model),
`--rate` (model-costing requests per second, default 1), `--state FILE`, `--dry-run` (no server,
no token), `--yes` (required when the host is not loopback), `-v`, `--scim-rotate`.
`--fact-prefix` is only for the load harness stub model (`scripts/load/stub.py`), which
treats a message as a statement only if it starts with `FACT `. Never use it with a real model.

Groups run in this order: people, ontology, files, saves, threads, questions, interviews,
memories, resolve, report. Between groups the script waits for the server's job queue to go idle.
It retries 409, 429 and 5xx with back-off. Personal memory is switched off during the model
groups and restored at the end.

Against a deployment: the same command with `--url https://...` and `--yes`. It writes real data
and spends model usage; get agreement first.

Safe to run twice: progress is kept in a state file under the system temp directory (never in the
repository), and the script also recognises existing files, people, groups, threads, interviews
and ontology branches on the server when the state file is lost.

## What it creates

| Kind | Count |
|---|---|
| People (SCIM) | 28, in 9 teams |
| Files | 33 (16 company, 14 team, 3 personal): fact sheet, org chart, goals, pricing, roadmap, release notes, architecture, SLA, ICP, playbook, 3 battle cards, customers CSV (12), 4 call notes, 2 win/loss, onboarding, security policy, incident process, 3 postmortems, on-call rules, expense policy, hiring, QBR |
| Saves | 150 (6 confidential), in 13 threads |
| Chat threads | 7, 26 turns, 8 ratings, 1 correction, 4 shares |
| Open-question asks | 14 questions, 19 asks |
| Interviews | 3 (8 replies) |
| Ontology proposals | 2 (1 merged) |
| Memories | 4 |

Planted problems are listed in `scripts/seed/acme/EXPECTED.md`: 19 contradictions (C01 to C19),
14 superseded facts, 14 open questions, private items. Run `--only report` to compare the server
with that list.

## Cost

Measured locally (stub model, Postgres, default rate): full run 554 requests, 0 failures, 447 s;
second run 27 requests, nothing added, 1 s.

Real model (`glm-5.4`, thinking off), `--sample` (18 saves, 4 files, 3 chat turns, 2 questions):
817 s, 153 requests, 0 failures. The server made about 741 successful model calls
(372 conflict checks, 314 summaries, 27 extraction, 23 router, 5 answer) plus 53 calls
refused with 429 and retried by the server. Files and saves are the costly part: a file runs
extraction, many conflict checks and summaries before the upload returns (about 100 s for the
first).

Estimate for the full seed at the default rate, scaling by item count: roughly 6,000 to 8,000
model calls and 1.5 to 2.5 hours, probably more, because conflict checks grow with the graph. This
is an extrapolation, not a measurement. The full seed was run only with the stub.

## Check the result

Run `python3 scripts/seed/seed.py --only report` and read `scripts/seed/acme/EXPECTED.md`.
Detection depends on the model. The stub detects none and answers every question, so a stub run
shows 0 conflicts and 0 open questions. In the real-model sample the server raised 3 open
conflicts: Brightwater renewal date (C02), EU region availability (C07) and the ICP team size
(C19); the report matched only C02. C04 and C14 are resolved by the script only if detected.
Many planted pairs have one side outside the sample, so they cannot appear there.

## No unseed

There is no way to remove what was seeded. Use the product's own erase, or a fresh database.

## Not possible through the API

- Authors: one token is one person; authors are named in the text.
- Goals: no goal API; goals exist only as text in documents and the ontology proposals.
- Tenant name (needs `KO_DEV_TENANT_NAME`), connectors (closed), skills and briefs, custom items,
  roles and clearances, model and Slack settings, file perceptions, widening file sharing,
  conflict evidence, voice.
- Timestamps: the server stamps everything with the run time; the 18 months of dates exist only
  inside the texts.
- SCIM people have no titles or roles and cannot sign in with the dev token. The script issues a
  temporary SCIM token and removes it; if the tenant already has one it skips people and teams
  unless `--scim-rotate` is given (which breaks an identity provider using that token).
- Saves go through a chat ask plus capture save, so the model must classify the message as a
  statement; some may be answered rather than captured and are recorded as not captured.
- Private-to-author cannot be verified with one token.
