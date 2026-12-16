# ADR 0023: Branches, new chats from a turn, side chats and parallel runs

- **Status:** accepted (2026-12-15)
- **Specs:** 0227, 0228 (wave 119), 0229, 0230 (wave 120), 0231, 0232 (wave 121)

## Context

The owner asked for the conversation features he uses in other chat apps: branch a chat from a
message, open a sub chat on a message, split a chat into a new session, and run several sessions
at once. Today a thread (spec 0032) is one straight line of turns in a private `People` scope,
the Ask screen holds one thread and one answer stream, and leaving a thread or pressing Stop only
closes the browser's stream: the server keeps answering and saves the turn anyway.

How other apps do it (from what we know of them; not re-checked for this ADR):

- **Branch from a message** (ChatGPT "Branch in new chat", T3 Chat "Branch off", Claude and
  ChatGPT "edit a message"): a new conversation that starts with the history up to that message;
  the original is untouched. Editing a sent message is the most used form of it.
- **New chat from here** (Claude Code `/compact`, chats that offer "continue in a new chat"
  near the context limit): a fresh conversation that carries a summary, not the whole history.
- **Sub chat on a message** (Slack threads, Claude Duet's task threads): a side conversation
  anchored to one message, shown under it, with the same audience as the main conversation,
  and a way to post the outcome back ("Also send to channel", a thread's report).
- **Parallel sessions** (Claude Duet, Cursor background agents, ChatGPT keeping an answer going
  when you switch chats): an answer keeps going when you leave; the list shows which are working
  and which have a new answer; Stop really stops.

## Decision

1. **A fork is a new thread.** Branch and New chat from here create a thread with an `origin`
   (`branch` or `split`, parent thread, turn, index). It is the forker's own private thread with
   its own `People` scope, whatever their role in the parent (a viewer may fork). It never depends
   on the parent afterwards: deleting the parent leaves it whole.
2. **A branch copies; it never links.** The turns up to and including the chosen one that the
   forker can read now (and whose answers they can still read, spec 0218) are copied as new
   `Turn` records. Each copy keeps the source turn's labels and its restrictive scopes **except
   the parent thread's own scope**, and gets the new thread's scope. When the parent had other
   members at the time, every copy also gets a new *audience* scope, `People(parent members at
   fork time)`, created for this fork and deleted with it. So the forker's branch can be shared
   later without showing the parent conversation to anyone who was not in it, and a restricted
   answer stays restricted by its labels, as everywhere else.
3. **New chat from here carries a summary.** One `Purpose::Summary` call over the turns the
   forker may read; stored as a `CarriedSummary` node with the union of their labels, the same
   scope rule as rule 2, and the set of askers it covers (for erasure). It is given to the answer
   engine as context for every question in the new thread and is a `basis` of each turn.
4. **A side chat shares the parent's scope.** A side chat is a thread with origin `side`,
   anchored to one turn, whose records live in the parent's own `People` scope. Its audience is
   the parent's, always: sharing the parent shares its side chats, unsharing hides them, and a
   side chat cannot be shared on its own. Roles come from the parent. Deleting the parent deletes
   its side chats in the same commit. A side chat reads the parent's turns up to its anchor as
   context; *Bring back* posts a short summary into the parent as a turn that names the side chat.
5. **Runs belong to the server, not the browser.** An ask is a run in a process-local registry
   keyed by tenant, person and thread. The browser's stream subscribes to it; closing the stream
   leaves it running; a returning browser re-attaches and gets the steps so far; Stop cancels it
   on the server before the turn is stored. Only the asker can watch or stop their run, because
   an answer in progress has no labels yet. One run per person per thread, a small cap per person
   (default 3), and the existing question quota. One Machine (`replicas: 1`) makes a
   process-local registry correct; a restart loses runs in flight, as it loses asks today.
6. **Names.** The UI says "Branch from here", "New chat from here", "Side chat", "Bring back to
   the main chat". "Branch" in the ledger sense (knowledge branches, the Ontology screen) is a
   different thing; the code uses `fork`/`origin` for chats so the two never share an identifier.

## Consequences

- Copies cost storage: a branch of a 40-turn thread writes 40 turn records. Accepted; chat
  threads are small next to knowledge.
- Erasure (spec 0039, 0053) already finds turns by asker, so copies are blanked with their
  originals. New: carried summaries and bring-back turns record the askers they cover and are
  blanked when any of them is erased.
- Files attached to the parent are attached to a branch when the forker can read them, so the
  copied answers keep their file names; a new chat from here carries no files.
- Not built: merging two branches, moving turns between threads, live co-watching of another
  person's answer, runs that survive a restart, notifications outside the app.
