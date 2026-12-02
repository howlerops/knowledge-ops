# Evals

Scripted-model tests prove the code handles the replies we imagined. These evals run the real
server against a real model and check what actually comes back, so failures like "extraction
returned three correct claims and the code discarded them" are caught by running.

`evals/run.py` is Python standard library only. It drives a **running** server over HTTP; it never
starts one and never calls a model provider itself.

## Cost warning

Every eval run makes real model calls through the server (ontology proposal, interviews,
extraction, routing, answers, memory). That costs money. **The evals are not part of
`scripts/check.sh`** and must not run in CI. Only `python3 evals/run.py --self-test` is, which
runs the harness against a tiny built-in fake server and makes no network calls beyond localhost.

## Running

Start the dev server with a provider (see `crates/api/src/main.rs` for all variables):

    export KO_DEV_TOKEN=dev-token
    export KO_PROVIDER=openai          # or anthropic
    export KO_MODEL=<model>
    export OPENAI_API_KEY=...          # or ANTHROPIC_API_KEY=...
    cargo run -p ko-api --bin ko-server

Then, in another shell:

    python3 evals/run.py --token "$KO_DEV_TOKEN"                    # all scenarios
    python3 evals/run.py --token "$KO_DEV_TOKEN" --only northwind   # one scenario
    python3 evals/run.py --token "$KO_DEV_TOKEN" --markdown evals/RESULTS.md \
        --provider openai --model <model>                           # also log the results

Options: `--url` (default `http://127.0.0.1:8080`), `--second-token` (a bearer token of a second
person, for `contradiction_two_people`; without it the same person plays both and the harness
prints a note), `--scenarios <file|dir>`, `--json <file>`, `--timeout`.

Use a **fresh server** for a clean result (the dev server is in-memory, so a restart is a reset).
Scenarios share one tenant: they propose an ontology only if the tenant has none, and use
different customers (Contoso, Fabrikam, Adventure Works), but earlier scenarios' claims and
questions stay visible to later ones.

The exit status is 0 only if every check passed, 1 if any failed, 2 if the server could not be
reached. Model replies vary between runs: a check that fails once and passes on a rerun points at
a prompt or tolerance problem, not at noise to ignore. Record failures in `RESULTS.md`.

## Scenarios (`evals/scenarios/*.json`)

    { "name": ..., "description": ..., "steps": [...], "checks": [...] }

Steps, run in order (a failing step is reported and the rest still run; `{run}` in a string is
replaced by a per-run id):

| `op` | fields |
|---|---|
| `ensure_ontology` | `transcript`, `slug`: propose and merge an ontology unless the tenant has types |
| `interview` | `topic`, `replies` (strings or `{text, language, confidential}`), `language`, `as` |
| `thread` | `id`, `title`, `as` |
| `ask` | `id`, `message`, `thread` (a thread id from a `thread` step; omitted = `/v1/ask`), `as` |
| `save_capture` | `ask`: save the capture a turn offered |

`as` is `primary` (default) or `second`.

Checks, run after the steps. Word lists are case-insensitive: `words` must all appear,
`any_words` needs at least one.

| `type` | passes when |
|---|---|
| `claim_exists` | a claim whose statement matches the words exists |
| `entity_exists` | a non-claim node whose `name` matches exists |
| `answered`, `unanswered` | the ask ended in an answer / an `unanswered` event |
| `answer_cites` | the answer cites a claim matching the words |
| `answer_mentions` | the answer text matches the words |
| `answer_cites_kind` | the answer cites a claim of `kind` (default `perception`) |
| `citations_sequential` | citation indexes are 1..n and every `[n]` in the text is one of them, first appearing in ascending order |
| `no_open_conflicts`, `open_conflicts_listed` | the answer's `open_conflicts` is empty / not empty |
| `standalone_mentions` | the turn's `standalone_question` matches the words (thread asks only) |
| `preference_handled` | `noted` event of kind `preference`, no capture offer, no queued question matching `question_words`, and a memory matching `memory_words` / `memory_any_words` |
| `capture_offered`, `no_capture` | the turn did / did not offer a capture (optionally matching words) |
| `memory_exists` | a memory matches the words |
| `question_exists`, `no_question` | an open question matches the words / none does |
| `conflict_open` | an open conflict has a claim for each group in `groups` |
| `search_knowledge_only` | `/v1/search?q=query` finds something and returns no Turn, Thread, Memory, Interview, Source, Question, Pack, ontology node |

Bundled: `northwind_contoso` (the first real-model run, extended by spec 0037 with an unmeasured impression, citation numbering and an unrelated conflict), `contradiction_two_people`,
`multilingual_reply`. To add a check type, add a function to `CHECKS` in `run.py`; `--self-test`
then validates every scenario file's step and check names, and the fake server in `run.py` must be
taught enough to pass any new scenario.

## Results

`RESULTS.md` is the log: date, provider, model, pass/fail per check. Append a section with
`--markdown evals/RESULTS.md --provider ... --model ...` after each run.

## Comparing models

`evals/bench.py` runs the whole scenario set several times against one model, each time on a
fresh in-memory server, and writes one JSON file per run to `evals/results/`:

    cargo build -p ko-api --bin ko-server
    python3 evals/bench.py --server-bin target/debug/ko-server --label openai \
        --model gpt-6.2-astra --runs 3 -- KO_PROVIDER=openai
    python3 evals/bench.py --server-bin target/debug/ko-server --label zai \
        --model glm-5.4 --runs 3 -- KO_PROVIDER=openai \
        KO_OPENAI_BASE_URL=https://api.z.ai/api/coding/paas/v4
    python3 evals/bench.py --server-bin target/debug/ko-server --label anthropic \
        --model claude-fable-5-2 --runs 3 -- KO_PROVIDER=anthropic

Everything after `--` is environment for the server. Any OpenAI-compatible service works
through `KO_PROVIDER=openai` and `KO_OPENAI_BASE_URL`; a base URL that already ends in a
version segment (such as `/v4`) is used as is. Provider keys come from the environment the
server runs in and are never written to a result file.

`python3 evals/compare.py` rebuilds `evals/MODELS.md` from the result files: one row per
model with runs, fully green runs, checks passed, mean time, retries and failed jobs, and a
per-model list of which checks failed and how often. `scripts/check.sh` runs
`compare.py --check` so the table can never drift from the results.

Run at least three times per model. A model is only as good as its worst run.
