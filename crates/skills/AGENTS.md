# ko-skills

Declarative skills, triggers, scheduler, outbound actions. CLOSED.

Read the root `AGENTS.md` first. The spec for this crate is in `docs/specs/` (see `docs/LEDGER.md`
for which one). Invariants and commands specific to this crate are added below by the agent that
implements it.

## Commands

    cargo test -p ko-skills
    cargo clippy -p ko-skills --all-targets -- -D warnings

## Invariants

- A run reads only through `Graph::view_as` with the audience person's own principal, built
  with `Graph::principal` for `Actor::Person(audience)`. `ask` runs with that person ctx too.
  The only system reads are the skill definition, audience lookup, `SkillState`, and existence
  checks (is a node new in a commit) whose results never reach the model or the output.
  Readability is checked before anything else is done with a node.
- Gathered context is wrapped in `<reference_data tool="..">` blocks, `<` and `>` in the data are
  replaced so it cannot close its block, and the prompt says it is data, not instructions.
- An outbound action runs only if it is declared on the skill, `SkillSettings::permits` it
  (in `allowed_actions`; on a regulated tenant also in `regulated_actions`) and is registered.
  At most 5 run per run; the rest are `Refused`. `slack.post` delivery follows the same
  allowed + registered rule. Never add a path that executes an action the model named without
  these checks.
- A run never writes knowledge. Its single commit (cause `Cause::Skill`, actor system, on
  `main`) holds a `SkillRun` node (scope `PersonPrivate(audience)`, only for `App`/`Mcp`
  delivery) and a `SkillState` node (label `internal`, uuid v5 of skill+person).
  `Skill` actors cannot write `main`, hence the system actor.
- Commits whose cause is `Cause::Skill` never trigger skills.
- `due` and `triggered_by` need a system ctx. Cron is five-field UTC, standard weekday numbers
  (`croner`).
- The `ask` tool uses `AnswerEngine::ask_read_only` (spec 0023): a skill run never queues a
  Question. The no-knowledge-writes test covers it.

## Erasing a person's runs (spec 0072)

- `SkillEngine::erase_person_runs(ctx, person, now)` (`Action::Erase` or system) blanks every
  `SkillRun` whose `audience` is the person: `output`, each action's `args` (a JSON string
  `[erased]`) and its outcome text (executed, refused or failed). Skill, audience, time, tool and
  action names and delivery stay. One commit with `ErasureMark::text`. Idempotent.

## Lost access (spec 0218)

- `list_conflicts` leaves out a conflict with a side the run's view cannot read or that is erased (its summary quotes
  both sides; the conflict node keeps the labels it was written with).
