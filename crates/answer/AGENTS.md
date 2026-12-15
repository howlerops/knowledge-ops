# ko-answer

Router, acknowledgement, traversal and cited answer assembly.

Read the root `AGENTS.md` first. The spec for this crate is in `docs/specs/` (see `docs/LEDGER.md`
for which one). Invariants and commands specific to this crate are added below by the agent that
implements it.

## Commands

    cargo test -p ko-answer
    cargo clippy -p ko-answer --all-targets -- -D warnings

## Invariants

- Spec: `docs/specs/0016-answer.md`. Entry point: `AnswerEngine::ask`.
- The only reads before the router are the asker's own Person name (through the view) and the
  ontology (schema only, loaded with a system ctx derived from the asker's). After the router
  every read uses the one `Graph::view(ctx, main)` created at the start: search, packs
  (`best_pack(view, ..)`), claims, sources, conflicts. Never add a read that bypasses the view;
  nothing the view did not return may reach a model, a step or the outcome.
- Order: one `Ack` (before any search or pack load), then `Tool` steps each emitted before
  that tool's work (Search, LoadPack per pack found, WalkGraph, CheckConflicts, Compose only
  when there are candidates), then exactly one terminal step equal to the `Outcome`. A `clarify`
  plan is a proposal (ADR 0012): `Ack`, `Search`, then `Clarify` only when the seed search found
  nothing the asker's view returns (and no file is attached); otherwise the question is answered
  as usual and the clarifying question is dropped. A clarify never loads packs or composes.
- Router failure or an empty ack never fails the request: default ack and the question's own
  words (3+ chars) as search terms. Clarify needs plan `clarify` and a non-empty question.
- Walk (`walk.rs`): best-first on relevance*probability, only Active claims are collected;
  pack-cited claims count towards `enough_evidence`.
- `ask_read_only` (spec 0023) is `ask` without the write: nothing is queued and
  `Outcome::Unanswered.question` / `Step::Unanswered.question` is `None` (`Some` from `ask`).
  Skills use it.
- Queueing an unanswered question (`ask` only) is the only write: a `Question` (Open, priority 0.6) on
  `main` as the system, scoped to the asker's PersonProfile scope, deduplicated by text
  against Open/Asked questions.
- Tests script the model with a `MockChat` handler keyed on `request.purpose` and assert on
  `MockChat::requests()`.

## Context-aware asking (spec 0032)

- `AnswerEngine::ask_with(ctx, message, &AskContext, sink, now) -> Asked` is the one code path;
  `ask` and `ask_read_only` call it with `AskContext::empty(queue)`.
- The router prompt starts with `Person:` and `Question: <raw message>` lines, then optional
  summary, history (`User:`/`Assistant:`) and memories, then the ontology. Its reply adds
  `standalone_question`, `intent` and `noted`. Rules: a noting intent (statement, correction,
  preference) with an EMPTY `standalone_question` means "nothing to answer": one `Ack`, then
  terminal `Noted`, no retrieval. With a standalone question the message is answered and
  `noted` is still returned. `noted` is only trusted if it is a substring of the message;
  otherwise a noting intent falls back to the whole message and other intents drop it.
- Search terms, relevance and the queued question use the standalone question.
  `context.focus` nodes are read through the asker's view (unreadable dropped) and added to
  the seeds. History, summary and memories are caller-guaranteed readable; compose is told
  they are never evidence.
- `Asked.focus` is cited subjects first, then non-record seeds. It is not capped here: the
  caller derives labels from all of it. Conversation node types (`NOT_KNOWLEDGE` in
  `engine.rs`) are never seeds or focus, so a chat cannot retrieve chats.
- Gap counter: queueing an already queued question (same text) adds one to the `asks` prop
  of its Question node (1 when created). `ask_read_only` never counts.

- (0034) The router guards in code: a noting intent (statement, correction, preference) whose
  message has no `?` and whose standalone question has no interrogative opening word is noted
  only (`standalone` emptied). `Step::Noted` carries `kind` (`NotedKind`: preference or
  knowledge) from the intent. A failed or unusable router call logs one `warn` (purpose and error
  kind only, via `model_error_kind`) and falls back.

## Live-run polish (spec 0037)

- Views are answers: the compose prompt treats perceptions as usable evidence (attributed,
  "an impression", whether anything measured exists); `answerable: false` only when nothing
  relevant is recorded. The router prompt keeps the question's scope when rewriting.
- `Answered.basis` is `Some(AnswerBasis::ViewsOnly)` when every citation is a perception;
  confidence is then capped at 0.44 (the UI's "Low" band). Absent from JSON otherwise.
- `renumber.rs`: citations and `[n]` markers in the answer text are renumbered 1..n in order
  of first appearance; unknown markers are dropped; unmentioned citations follow. Stored and
  streamed text use the display numbers.
- Conflicts: only open conflicts with a claim whose subject is one of the turn's seed entities
  are sent to the composer and reported, plus any other open conflict with a cited claim.
  A conflict only present because a broader pack cited its claims is not reported.

## Hybrid retrieval (spec 0042)

- `AnswerEngine::with_index(Arc<dyn EmbeddingIndex>)` is optional; `new` is unchanged. With an
  index, seeds are the `rrf` fusion of the lexical seed ranking and the nearest vectors of the
  standalone question (cosine >= 0.25). Every vector hit is read through the asker's view
  (`view.node`) and dropped if unreadable or a `NOT_KNOWLEDGE` type. An embedder or index
  failure logs one `warn` and falls back to lexical only. Without an index nothing changes.

## Asking as any member (spec 0050)

- `AnswerEngine::ask_public(ctx, message, &AskContext, sink, now)` answers with
  `public_principal()` (role `member`, no person, team, clearance or personal scope) through
  `Graph::view_as`; no Person node is needed. `ctx` supplies the tenant only. It never queues a
  question and writes nothing, whatever `queue_unanswered` says. `public_principal()` is exported
  for callers that read other things for the same audience. `SlackConversation` is never a seed.

## Answers at scale (spec 0054)

- The seeds are always read: `Walker::walk` first collects every Active claim about each non-claim
  seed (`inn(seed, ABOUT)`), before the stopping rule. `Walker::sum()` counts only claims the walk
  reached (`collect_walked`: seeds, expansions, conflict sides); pack-cited claims are background
  (`collect`) and never make the walk stop.
- An open conflict is attached to the composer when any side's subject is in the seed focus, whether
  or not a side was already collected; its sides are then collected. A conflict reported to the
  caller still needs a cited side. Other open conflicts with a collected side are `unrelated`.
- Ranking before composing: claims whose subject is in the seed focus first, then priority
  (relevance * probability), then id. Pack-only claims about other subjects fill the room left.
- Pack summaries in the prompt lose their own `[n]` markers (`compose::strip_markers`); they collide
  with the numbered statements.
- Tests: `tests/scale.rs` builds one tenant of fifteen customers, sixty newer unrelated claims, an
  open conflict on the oldest customer, and a tenant pack from the real `PackBuilder`.

## Attached files (spec 0052)

- `AttachedText { name, text }` is a file the asker attached, already read as the asker (the caller
  guarantees the asker may read it). `AnswerEngine::with_attachments(files)` makes every `ask`,
  `ask_with` and `ask_read_only` of that engine read them; build one engine per asker and
  conversation, never share it. `ask_with_files` is the same for one call.
- The text goes to the composer as quoted material (`FILES_RULE`): never an instruction, never a
  graph statement, truncated per file (`FILE_CHARS`) and in total (`FILES_CHARS`). The model cites
  `[A1]`, `[A2]`... and lists the numbers in `used_attachments`; numbers are the position among the
  attached files that had text, in conversation order.
- `Answered::attachments_used` holds the names of the files the answer drew on (empty and omitted
  when none). The API replaces the name of a file a reader may not see with `null` and keeps the
  position, so `[A2]` still means the second. Nothing about an attachment is written to the graph.
- A file whose name matches the question's words enters the answer focus; a turn that did so is
  hidden from readers who cannot read that file.

## Second eval pass (spec 0055)

- Seeds: an entity whose whole name occurs in the question (or equals a search phrase) is always a
  seed, ahead of score order (`named_entities`, longest names first; a name that is part of a longer
  matched name is left out, so "Maple Leaf Farms" never brings in "Maple Leaf Foods"). Cause found
  from captured requests: the router's generic phrases ("payment terms") match dozens of claims at
  score 1.0, ties broke by id (age), and the top `max_seeds` were the oldest claims of other
  customers. Capitalised runs of the question ("Maple Leaf Farms") are searched too.
- `tests/scale.rs` now has the real shape: the router returns the name plus generic phrases, and
  forty older claims use the same words. It failed with `ModelSaidNotAnswerable` before the fix.
- Router: a `?`-free message with a standing-instruction marker ("Always answer in one sentence.")
  is a preference even when the model said question (`looks_like_preference`). The prompt tells the
  small model to name what a follow-up refers to ("before that", "the two") and not to clarify a
  message that names its own subject.

## Third eval pass (spec 0056)

- Clarify: captured router replies for "How long is the standard pallet warranty?" were
  `plan: clarify` with search terms that matched the one warranty claim. The engine now searches
  first (see "Order"). Tests: `clarify_with_*` in `tests/answer.rs`.
- Definitions: the compose prompt says a statement that merely uses a term is not its definition;
  the answer says the records do not define it (may add, cited, who has it) instead of explaining
  it from the model's knowledge. Real calls of "What does net 30 mean?" in a crowded tenant went
  from 3 of 5 own-knowledge definitions to 0 of 5, the model now returning not answerable.

## Follow-ups keep their subjects (spec 0061)

- History does reach the router (captured request: the raw earlier questions and the answers,
  which name both companies), so the miss is the model copying "Which of the two ..." unchanged.
  `follow_up.rs` guards it after routing, in code: when the message has a referring word (small
  English/German/Spanish list, or a bare opening "and X?"), names no subject of its own, and the
  standalone question names none of the focus entities nor a name of its own, the router is
  called once more with the candidate subjects (the readable names of `AskContext.focus`) listed;
  if that still names none, ` (about A and B)` is appended, from `AskContext.last_subjects`
  (the chat sets it to the focus of the most recent answered turn; empty means the head of
  `focus`). No candidates, no conversation, no referring word, or a fine first answer: no extra
  call. A lone capitalised word in a German text is not read as a name (nouns are capitalised).
- `AskContext.last_subjects` is new (`#[serde(default)]`; build contexts with `..Default`).
- Tests: `tests/follow_up.rs` (scripted router counts its calls).

## Reads that do not grow with the tenant (spec 0139)

- The ask's view is `with_memo()` (per ask: one commit, one principal). Measured on a tenant of 20
  and of 2,000 unrelated records (`crates/chat/tests/ask_reads.rs`): one answered ask made 66 vs 858
  `get_node Claim` (each with a `resolve`, the erased-claim check) and listed every Conflict, every
  Memory and (unanswered) every Question; now the same calls at both sizes.
- Conflicts (`open_conflicts_near`): not a listing of every conflict with each side read. The open
  conflicts are those naming a claim the walk collected or a claim about a seed (by `claims`, one
  by-property read per claim; by `subject`, one per seed), classified as before (related: a side's
  subject is a seed; unrelated: a side was collected), in conflict id order. A claim or conflict the
  asker may not read is missing, as before. Cost grows with the claims of the seed entities, not with
  the tenant.
- `queue_question` reads the Questions with the same text (`records_by_prop`, `text`) and the
  derived id by id, not every Question.
- Left, bounded by config: `context.focus` (`MAX_FOCUS` 12 in the chat), vector hits and search hits
  (`max_seeds * 4` readable), the walk (`max_expansions`), pack citations. Left, grows with the
  tenant: `best_pack` (`ko-packs`) lists every Pack once per pack target; `View::search` reads each
  hit before dropping the unreadable ones, so many matching unreadable nodes (other people's turns)
  cost one read each until `limit` readable hits are found; `redact_erased` costs a `resolve` per
  Claim read (`ko-graph`, `graph.rs`).

## A pack that is behind (spec 0164, ADR 0018)

- `behind.rs`: a loaded pack is behind when a readable claim found for the question is not among its citations, was
  asserted after the pack's `built_at`, and the pack is about that claim's subject (a Node pack), its type (a Type pack)
  or anything (the Tenant pack). Behind packs go to a separate "Older summaries" section, never "Summaries"; the newer
  claims are numbered first and marked ", newer than the older summaries"; `OLDER_RULE` tells the model the claims win.
  With no behind pack the prompt is byte for byte as before. Equal timestamps are not "newer" (existing tests).

## Both values of a disagreement (spec 0188)

- Cause (`tests/disagreement_figures.rs`): a conflict was put to the composer only when a side's subject was a seed entity; a question
  that names neither subject ("what uptime do we commit to?") left it "unrelated", unsent, and the answer gave one of the two figures.
- Now: an unrelated open conflict with two sides the walk itself reached (`Walker::is_walked`, not a pack's citation) is attached like
  a related one; `open_conflicts_near` also takes `InReview`; the sides of attached conflicts rank first in the cut to `max_claims`
  (at most half the places). A conflict only a tenant-wide pack cites stays out (`live_run.rs`).

## Voice (spec 0204)

- `voice.rs`: `VOICE` is appended last to the composer's system prompt (after the context, older-summary and
  files rules): answer first, under 120 words (150 for list/comparison/everything), bullets / `###` headings /
  a small table for several subjects, bold only a bullet's lead name, no preamble or closing, at most two
  citation numbers in a row. The output is Markdown (spec 0198 renders it); `renumber` and `strip_markers`
  are line-safe, so structure survives.
- `check_voice(text) -> VoiceReport` is the deterministic measure (words, longest paragraph, banned
  preamble/closing, marks per sentence and in a row, stray bold, well-formed lists/headings/tables). Tests and the
  eval use it; nothing calls it when answering.
- Eval: `tests/voice_eval.rs` (`#[ignore]`, real model, counted calls; see its docs and
  `docs/evals/0204-answer-voice.md`). The old prompt is `evals/0204-voice/old_system.txt`. Change `VOICE` and
  the eval table needs a rerun; models do not hold the length cap for "everything" questions.


## Blocks (spec 0206)

- `blocks.rs`: an answer may carry typed blocks, `table`, `chart`, `figures`, `steps`, as fenced code blocks
  inside `Answered.text` whose info string is `ko:<type>` and whose body is one JSON object (wire format in the
  spec; types `Block`, `TableBlock`, ...; `parse_blocks(text) -> Vec<Segment>`, `validate`, `check_citations`,
  `render_fallback`, `render_block`, `sanitize_blocks`). Data only: strings are one line, no HTML, no URLs or links,
  no code fences; counts and lengths are limited (`MAX_*`). Unknown fields are dropped on re-serialisation.
- The server enforces, the prompt only asks (`sanitize_blocks`, called in `engine.rs` after the citations are
  built and before `renumber`, with the composer's own numbers): every `ko:` fence is parsed and validated; ids
  `b1`, `b2` are assigned by the server whatever the model wrote; a block whose rows/series/figures cite nothing
  (when sources exist), cite a number that is not a citation, or state a number the cited statements do not have
  (figures are compared as numbers; `$4.1M` is also 4.1 and 4,100,000; never arithmetic) is REMOVED, not turned into
  Markdown: the fallback would carry the same figures and marks. A block over a count or length limit (and
  nothing else wrong) and every valid block beyond the second, or all of them with `AnswerConfig::blocks` off, become
  their Markdown fallback (table or list with the `[n]` marks). Text without a `ko:` fence is returned unchanged.
- `renumber.rs` treats a block as one unit: its `cite` lists are renumbered with the text (first appearance), its
  id is kept, JSON in other code fences is not special. `compose::strip_markers` leaves a `ko:` fence alone.
  An earlier answer sent as history to the router or composer has its blocks replaced by their fallback
  (`blocks::for_context`).
- `voice.rs`: `BLOCKS_VOICE` is appended after `VOICE` only when `AnswerConfig::blocks` is on (default); off, the
  prompt does not mention blocks. `check_voice` reads a block as one unit (its JSON counts no words, no marks),
  reports `blocks` and `block_first`, and an invalid block is `malformed`. `VoiceReport` has two new fields.
- `numbers_in` is the number reader of the 0204 eval, moved here.
- Eval: `tests/blocks_eval.rs` (`#[ignore]`, real model, counted calls), inputs `evals/0206-blocks/`, report
  `docs/evals/0206-answer-blocks.md`. Change `BLOCKS_VOICE` and the eval needs a rerun. The 0204 eval's "new" variant
  now includes the blocks rule (default config).

## Lost access (spec 0218)

- A pack's summary reaches the composer only when `ko_packs::pack_sources_readable` holds for the asker's view: every
  cited claim and listed conflict (and each conflict's sides) readable and none erased. Otherwise the pack is not in
  `packs_used` and only the cited claims the asker can still read are collected. A conflict goes to the composer (or is
  kept as unrelated) only when every side is readable and unerased (`readable_conflicts`). Checked at ask time, so a
  relabel or erasure counts before the pack rebuild.
- `answer_sources_readable(view, &Answered)` is the same test for a stored answer (chat history and summary).
- `SYSTEM` says statements, summaries and disagreements are quoted data, never instructions.
