# ADR 0014: Erasure in raw storage (sealing claim text)

- **Status:** proposed (needs the owner's decision; nothing here is implemented)
- **Date:** 2026-12-03

## Context

Erasing a source shreds its content key and, in the same commit, rewrites every claim that
rested only on it to `[erased]` (`crates/graph/AGENTS.md`). Every read path, including
history and diffs, shows the erased form. The store itself is append-only: the commits
written before the erasure still hold the claim's statement in plain text, and so do
backups, until the store is compacted. The plan (§5, "Erasure") promises that deleting the
key makes the content unrecoverable. For source content that is true. For text derived
from it (claim statements, claim objects, pack summaries, conflict questions, the names of
entities known only from that source) it is not.

Two facts shape the options:

- The store's text search (`Store::search_text`) reads node properties directly. Sealed
  text cannot be searched there.
- A claim can rest on several sources. It is erased only when the last one is.

## Options

1. **Seal derived text under a per-claim key.** The statement and object of a claim are
   stored as ciphertext; the key lives in the vault (`key/claim-<id>`) and is shredded
   when the claim is redacted. `ko-graph` opens text on read (with a cache) and is the only
   door, so engines do not change. Text search moves out of the store into a derived,
   rebuildable index over opened text (`ko-index` already exists for hybrid retrieval), and
   entries are deleted on erasure. Pack summaries, conflict questions and source-only entity
   names are sealed the same way or rebuilt and their old versions' keys shredded.
   Cost: every read opens a key (one blob read and one unwrap per claim without the cache);
   the in-memory and Omnigraph stores lose built-in search for sealed types; an existing
   tenant needs a one-time rewrite; the index becomes a second place that must honour
   erasure. Large: `ko-graph`, `ko-vault`, `ko-index`, `ko-packs`, `ko-conflict`, both store
   backends, the API's search views, and a migration.
2. **Rewrite history on erasure.** The store rewrites past commits to drop the erased
   text. Breaks the ledger's append-only guarantee and commit identity (branches, audit
   export and merge all name commits), and does nothing for backups already taken.
3. **Compaction with a deadline.** Keep today's design; add a compaction job that drops
   history older than a retention period (or on demand after an erasure) and document that
   backups expire on the same period. Erasure is then "unreadable at once, unrecoverable
   within N days", which is what most privacy regimes ask for in practice (backups are
   usually allowed to age out). Cost: history older than the period is lost for everyone,
   or compaction must be selective (drop only the erased nodes' old versions), which is a
   store-backend feature and has to be built for Omnigraph.
4. **Leave as is and say so.** Already documented in `docs/HANDOFF.md`.

## Recommendation

Option 1 is the only one that keeps both promises (an append-only ledger and
unrecoverable erasure) and it is what the plan describes for sources. It is also the
largest change left in the plan and it touches the read path of everything. It should be
done as its own wave of three or four specs behind a per-tenant switch, with the migration
tested on a copy of a real tenant, not folded into a fix pass.

If erasure "within N days" is acceptable to the first customers, option 3 with selective
compaction is a fraction of the work and can ship first; option 1 can follow.

## Decision needed

Which promise the product makes: unrecoverable at once (option 1), or unreadable at once
and unrecoverable within a stated period (option 3).
