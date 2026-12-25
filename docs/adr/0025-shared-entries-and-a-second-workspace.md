# ADR 0025: Shared entries for another product, and a real workspace beside the sample

- **Status:** proposed (2026-12-24). The owner asked for the connection to be built; he approves
  this record with the merge.
- **Specs:** 0235 (shared entries), 0236 (a second workspace from the environment), 0237 (its admin takes the sample admin's address)

## Context

Laelaps runs coding agents in cloud workspaces. The owner wants what he agrees with them (decisions,
plans, ideas) to outlive a task, and wants knowledge-ops to be its permanent home. Laelaps keeps a
working copy, because our one Machine sleeps when idle and no task may wait for it. Agents only
suggest; a person presses Keep, and Laelaps saves the entry as that person.

What existed: documents with full history (ADR 0021), personal tokens for `/mcp` (spec 0217), and one
workspace with sample data. What did not: a shared document made from outside, a way to keep one out of
the automatic reading, any list of changes, and a second workspace.

## Decision

1. **An entry is a document.** It is a `FileItem` in the company placement with an `entry` record on
   the node (kind, state, project, date, source link, what it replaces). Text, versions, restore,
   editing in the Vault, search and erasure are a document's, not a second copy of them.
2. **One change counter per workspace.** Each commit that changes an entry takes the next number as the
   entry's `rev`, in that same commit, whichever door the change came through. Commits on `main` are
   serial, so "everything above n" misses nothing. `rev` is both the cursor of the change list and
   what a change must name (`base_rev`), so there is one number to keep.
3. **Erased is a change.** An erased entry leaves its tombstone with its `rev`, so a working copy
   learns to drop it. Labels are refused on entries, because one would hide an entry from some
   readers without a word in the list.
4. **No model reads an entry by itself.** `Item::is_ingested` is the one question the document save,
   the worker, crash repair and interviews ask; it is false for every entry. A person may still
   attach one to a chat.
5. **Plain routes, not MCP tools.** Agents hold the MCP connection and must not write entries. The
   routes are `/v1/entries*`, opened by the personal token that exists; it opens nothing else new.
6. **The second workspace is made from the environment,** by one setting that holds its admin's
   address (`KO_WORKSPACE_ADMIN_EMAIL`). While it is unset, nothing happens. A failure is logged and
   never stops the server or touches the sample workspace.
7. **One address, one workspace stays** (ADR 0022). An admin can hand over a sign-in link for anyone
   they add. If one address could be in two workspaces and switch between them, an admin of one could
   add a person, sign in as them and walk into the other. So the real workspace's admin uses an address
   the sample workspace does not have; a plus-address of the same mailbox works.
   Or the other way round (spec 0237, 2026-12-25): the operator gives the sample's admin another
   address first. An address stays unchangeable inside the product, for an admin and for SCIM alike:
   changing someone's address changes who can sign in as them, so only the environment can.

## Consequences

- Entry fields other than the text are not versioned; the ledger has who changed an entry and when.
- Listing reads every entry of the workspace each time. That is right for hundreds, not for tens of
  thousands; a by-property range on `rev` would be the next step.
- A personal token still opens `/mcp`, which can ask questions with the server's model key. A token
  for entries only would need a scope in the token table; not built.
- An image from before this change does not know an entry from a document: after a rollback it would
  read entries with the model, and an edit there would drop the entry's fields. Once there are entries,
  fix forward.
- The storage cap (`KO_QUOTA_STORAGE_BYTES`) is per workspace, so two workspaces may together ask for
  more than the volume holds; `KO_MIN_FREE_MB` still keeps the volume from filling.

## Alternatives considered

- *A table of its own for entries.* It would rebuild versions, editing, erasure and search.
- *The commit log as the change list.* It covers every door by itself, but a page needs a stable end,
  a purge rewrites history, and Laelaps would hold commit ids it cannot compare.
- *A workspace switcher.* The right shape for later, and needs sessions that know how the person
  proved their address (point 7).
