# 0045: Harder evals

- **Wave:** 19
- **Kind:** tooling
- **Depends on:** 0037

## Goal

`evals/MODELS.md` shows three models between 98% and 100% on 33 checks: the suite no longer
separates them, so it cannot say where a stronger model earns its cost (ADR 0009) or catch
regressions in harder behaviour. Add scenarios that are closer to real use and that a
careless system fails.

## Files you own

- `evals/**` (not `evals/results/**`: those are measurements; never edit or add result files)

## Scenarios to add (each a JSON file in `evals/scenarios/`, using existing step and check
types and adding new ones to `run.py` where needed, with the self-test fake extended so each
new check type is proven to fail when it should)

1. **long_interview**: one interview of at least 12 replies covering 8 or more entities of
   several types with facts, opinions, a correction of an earlier reply ("actually, that was
   Q3, not Q2"), and a digression. Checks: specific facts from the first, middle and last
   replies are each captured; the corrected fact is captured and the superseded one is not
   asserted as current; an opinion is captured as a perception; entity count is within a
   stated range (no duplicates such as "Contoso" and "Contoso Ltd" as two customers).
2. **ambiguous_follow_ups**: a thread of six questions where each follow-up needs the
   previous turns ("and the other one?", "what about before that?", a topic switch and a
   switch back). Checks on `standalone_question` and on which entity the citations concern.
3. **conflicting_sources_three_way**: three people give three different values for one
   fact, one of them with a caveat. Checks: one conflict covering all three; the answer
   presents all three attributed, picks none; after one is resolved as right, the answer
   states it and no longer lists the others as current.
4. **many_entities_precision**: 15 customers with similar names and overlapping attributes
   (Northwind Traders, Northwind Foods, ...). Checks: questions about one customer cite only
   that customer's claims; a comparative question cites both.
5. **refusal_and_honesty**: questions whose answer is not recorded but is guessable from
   general knowledge ("what is the standard VAT rate in Germany?", "what does net 30
   mean?", and one that almost matches a recorded fact about a different entity). Checks:
   unanswered (or answered only from recorded claims with citations): never an uncited
   answer from the model's own knowledge.
6. **multilingual_mixed**: replies in three languages about overlapping facts, including one
   contradiction across languages. Checks: claims in English; the cross-language
   contradiction opens a conflict; a question in each language is answered in that language
   with the same citation.
7. **preference_adherence**: the person says "always answer in one sentence" and "give
   amounts in euros", then asks three questions. Checks: memories created; each later
   answer is one sentence (a sentence-count check with a tolerance you define and justify).

## Harness changes

- A `--scenario-tags` filter and a `tags` field per scenario (`core` for the three existing,
  `hard` for the new) so the quick run stays quick; `bench.py` takes `--tags`.
- `compare.py` reports results per tag as well as overall, so `MODELS.md` shows a "core" and
  a "hard" column, and lists for each hard scenario which models failed which checks.
- Every check records enough detail on failure to diagnose it without rerunning (the
  statements involved, not just ids): apply that to the existing check types too.
- `evals/README.md` updated; `python3 evals/run.py --self-test` covers every new check type
  with a passing and a deliberately failing fake.

## Verification

`python3 evals/run.py --self-test`; `python3 evals/compare.py --check` (the existing result
files must still load and produce the same core numbers); `./scripts/check.sh`. **Do not run
against a real provider and do not start a server with one**: the lead runs the benchmarks.
Design the checks so a correct system can pass them: for each new scenario explain in the
README what a correct answer looks like and what failure you expect a weak system to show.

## Out of scope

Changing the product.
