# ko-chat

Conversation threads with context, personal memory, and capture of knowledge from chat.

Read the root `AGENTS.md` first. Spec: `docs/specs/0032-chat-threads-memory.md`. Open crate,
same layer as `skills` and `connectors`.

## Commands

    cargo test -p ko-chat
    cargo clippy -p ko-chat --all-targets -- -D warnings

## Invariants

- Node types owned here (implemented with `KernelType`, so `Record<T>` and `View::record`
  work): `Thread`, `Turn`, `ThreadSummary`, `Memory`, `CaptureProposal`, `Feedback`,
  `ChatSettings`, `TopicStats`.
- Access is enforced by the graph, never by filtering in this crate. A thread has its own
  `ScopeKind::People(owner + participants + viewers)` scope (one per thread, never shared by
  two threads with equal members), and the Scope node is itself in that scope. Sharing
  rewrites the Scope node and the Thread in one commit. A reader outside the set gets
  `UnknownThread`; the role check (`NotOwner`, `ReadOnly`) only runs after a successful read.
- Every write is `Graph::tx_on_behalf_at(system, main, Actor::Person(p), head_of_the_read)`,
  after the person's own view proved entitlement; retried on `HeadMoved` (`engine::retry`).
- A Turn carries the thread scope plus the union of the labels and the restrictive scopes
  (PersonPrivate, PersonProfile, People) of everything it shows or was shaped by: cited
  claims, reported conflicts, packs, focus nodes, and the history turns and summary used as
  context. `thread()` returns turns the reader cannot read as `Hidden`. Anything new that
  feeds a turn must be added to `basis` in `ask.rs::store_turn`.
- The summary is a separate `ThreadSummary` node (a Thread node carrying the union labels
  would hide the whole thread), read through the asker's view: readable means every covered
  turn is readable. It is stored with the union of the covered turns' labels and scopes.
- Memories: `PersonPrivate` scope, only the owner's are ever read, passed to the answer
  engine only for their owner's own question, never stored on a Turn or in a summary.
- Capture: `ask` only offers (proposal in the asker's private scope). `save_capture` and
  `correct` write Sources scoped like interview replies (Tenant plus team scopes). A correction
  quotes the disputed statement, so its Source carries that claim's labels, and stays inside
  that claim's scopes when it is restricted to people.
- `TopicStats` nodes are `internal`, id derived from the subject, hold subject and count only.
- Tests script `MockChat` by purpose and scan `MockChat::requests()` for leaks; the system's own
  summarisation request legitimately covers the whole thread.

- (0034) Turn labels (`ask.rs::store_turn`): the union of the labels of the history turns and
  summary used as context, the cited claims, the reported conflicts, and the claims and
  conflicts present in the pack summaries loaded (`Pack.citations`, `Pack.open_conflicts`). A
  pack's own labels are a clearance profile, not content, so they are not used; packs and focus
  entities contribute restrictive scopes only. Memory extraction output passes `rejection_kind`
  (credentials, sensitive categories) before it is stored; only the kind is logged.

## Memory curator (spec 0059)

- The curator is not called on a turn whose intent is `Question` or `Other`: such a turn
  adds, rewords and removes nothing. A message that mixes a fact about the person with a
  question and is routed as a question is therefore not remembered.
- A removal needs a `because` that occurs word for word in the message; others are dropped.

- (0061) `prepare` sets `AskContext.last_subjects` to the focus of the newest visible turn that was
  answered; the answer crate appends those subjects to a referring follow-up whose rewrite names
  nobody (see `crates/answer/AGENTS.md`).

- (0069) `ChatEngine::erase_person_text(ctx, person, now)` (needs `Action::Erase`): every turn the
  person asked, in threads of any owner, gets message, rewritten question, `noted`, step text, answer
  text and cited statements set to `[erased]`; a thread they own gets title `[erased]` (a `slack:` key
  title is not words and stays); the summary of a thread with a blanked turn is blanked; their memories
  are blanked in the marked commit and deleted in the next (the purge only reaches nodes that still
  exist after the marked commit). One `ErasureMark::text`. Not touched: `CaptureProposal.text`,
  `Feedback.comment`, other people's turns (also when they quote the person).

## Erasing a person's records (spec 0072)

- `ChatEngine::erase_person_records(ctx, person, now)` (`Action::Erase` or system) blanks
  `CaptureProposal.text` for proposals whose `person` is the erased person and `Feedback.comment`
  for their feedback, in one commit with `ErasureMark::text`. Ids, thread, turn, kind, status,
  rating stay. Idempotent. The API calls it after `erase_person_text`. (The "not touched" list
  above no longer applies to proposals and feedback.)

## Lost head races (spec 0106)

- `engine::retry` tries a commit up to 100 times (`ATTEMPTS`; it was 5) against the new head
  (no wait between tries), and returns `HeadMoved` only when all fail. It
  wraps only the commit of a turn, capture, thread or memory write, never a model call, so a retry
  is cheap and repeats nothing visible. A closure given to `retry` must read the head itself on
  every call and must be safe to run again.

## Reads that do not grow with the tenant (spec 0139)

- `relevant_memories` and `memories_in` read the person's Memory nodes with one `nodes_by_prop` on
  `person` through the asker's view (same set as listing every Memory and keeping `person ==`;
  other people's memories were unreadable anyway). `begin` gives its view a memo (one read-then-write,
  pinned to one commit and one principal), so a node `store_turn` looks at twice is read once.
- Test: `tests/ask_reads.rs` counts every store call of an answered and of an unanswered ask on a
  tenant of 20 and of 2,000 unrelated records and asserts they are equal except `nodes_by_type Pack`
  (`best_pack`, `ko-packs`), which it asserts still grows. See `crates/answer/AGENTS.md`.
- Bounded by the thread or by config, left: `turns_of` and the per-turn `node` in `prepare` (turns
  of this thread), `restrictions` (citations and pack citations), the topic counters (cited
  subjects). `popular_subjects` and the erase paths list a whole type by design (not on the ask).

## Remember reads the memories once (spec 0157)

- `remember` reads the person's memories once, with the system view at commit `read_at`, for the prompt. The write's view
  (`begin`, the system's view of `main`, pinned to the head it reads) starts from that same list when its commit is `read_at`
  (same principal, same commit, same set); if any commit landed during the model call it reads again, so a memory changed in
  between is never overwritten from a stale list. A retry after `HeadMoved` always reads again (the head is newer).
  The reads that were already skipped stay skipped: memory off for the person, and an intent of `Question` or `Other`, return
  before the first read.
- Test: `tests/ask_reads.rs` `a_remember_run_reads_the_persons_memories_once` (one `nodes_by_prop Memory person` per run on
  a small and a large tenant; the memories written are the reworded one and the new one, oldest first).

## Remember for several turns at once (spec 0162)

- `remember_group(ctx, &[(TurnId, now)])` returns one result per turn, as `remember` would: the same memories in the same
  order for the same turns (`remember` stays, and is the path the equivalence test compares to). Both use `plan`, a pure
  function of (turn, now, list shown, list written onto, curator's answer); an added memory's id is fixed when the reply is
  read (`Added.id`), so a write planned again names the same memory.
- Reads once per group: each turn, and each person's memories at the head the group started at. Model calls: one chain per
  person, the chains concurrently (`futures::future::join_all` in the one task, so the `background` marker and the read scope
  hold). Inside a chain each turn is shown the list the earlier turns left, as the one-by-one path shows it (the plan's
  list, sorted `(created_at, id)` as a read gives it); two turns of one person are never in flight together.
- Writes after all calls, person by person: one commit, attributed to that person, for as many consecutive turns as touch
  different memory ids (a turn that touches one an earlier turn of the segment touched starts the next commit), so every
  memory has the versions the one-by-one path gives it. Different people never share a commit: it names who wrote it.
  The list a write starts from is the one the plan used when the write's head is one the group knows (the head it read at, or a
  commit it made on top of that: those touch only other people's memories); at any other head it is read again and the same
  answers are planned onto it. The repeats are in `write_segment`'s `retry`; no model call is repeated.
- A turn whose call fails returns its error and writes nothing; the person's later turns go on (shown the list without it).
  A write that fails for good fails that person's remaining turns (planned on it), as `ChatError::Store(Backend(text))`.
- Tests `tests/remember_group.rs` (equivalence on fixed inputs with `Script::memory_fn`, the cap, a failing call, a person's
  ctx). The worker's tests cover concurrency, the limiter and a moved head.

## Lost access (spec 0218)

- `prepare` keeps a prior turn as history only when `ko_answer::answer_sources_readable` holds for the asker now, and
  the running summary only when every visible turn older than the history window passes too. A turn's labels were
  fixed when it was written; this catches a later relabel or erasure. The user view in `prepare` has a memo.

## Branch and new chat from here (spec 0227, ADR 0023)

- `ChatEngine::fork(ctx, parent, at, mode, now)`: the caller must read the parent (any role, a viewer
  too) and the turn `at` (`UnknownThread` / `UnknownTurn`; a side chat parent is `UnknownThread`).
  The new thread is the caller's own, with its own new `People({caller})` scope (made as
  `create_thread` makes it), an empty title and `origin` set.
- Carried turns: the parent's turns with `index <= at.index` the caller's view reads **and**
  `still_readable` (spec 0218); the rest count in `left_out`. None is `NothingToCarry`, nothing written.
- Branch copies keep the source's labels and every scope of the source except the parent thread's
  own (non-restrictive scopes are kept too: dropping one would only widen access), plus the new
  thread's scope, plus the audience scope `People(parent members at fork time)` named
  `fork-audience:<thread>` when those members are not exactly `{caller}`. Captures, feedback and
  ratings are not copied.
- Split: one `Purpose::Summary` call over the carried turns (no turn copied), stored as the
  crate-private `CarriedSummary` (`det_id("carried", thread)`) with the union of their labels, scopes
  as a branch's copies, `askers`, and `drew_on` (what the summarised answers cited, with no text).
  The commit re-reads the parent; if the carried set changed while the model wrote, the summary is
  asked for again (at most 3 rounds), never stored over a different set.
- `prepare` (and `carried()`) reads the carried summary through the asker's view and uses it only when
  every `drew_on` answer passes `answer_sources_readable` (spec 0218); then it is prefixed
  "Earlier, in the chat this one came from: " before the thread summary and is a `basis` of the turn.
- Deleting a fork deletes its audience scope and carried summary; deleting a parent leaves forks whole.
  `erase_person_text` blanks carried summaries whose `askers` hold the person (counted in `summaries`);
  `erase_person_records` blanks then deletes carried summaries of the person whose thread is gone.
- Not yet listed by name in other crates (`ko-answer`/`ko-index` `NOT_KNOWLEDGE`, `ko-conflict`
  `UNREAD_TYPES`, `ko-graph` purge `INTEREST`): `CarriedSummary`. Access is enforced by its labels
  and scopes either way.
- Tests: `tests/forks.rs`.

## Stopping an answer (spec 0229)

`Stop` is a shared signal. `ask` is `ask_stoppable` with a `Stop` nobody stops. A stop counts
until `Stop::begin_storing` (one atomic step, so a stop and the start of storing cannot both
win); after that the turn is stored and the caller reports `finishing`. A stopped ask stores no
turn, but the answer engine may already have queued an unanswered question.
