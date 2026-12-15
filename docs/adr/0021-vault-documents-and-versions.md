# ADR 0021: Vault documents written in the app, and how their versions are kept

- **Status:** proposed 2026-12-11 by worker w0205 (spec 0205). The owner approves or reverses it
  with the merge.
- **Date:** 2026-12-11

## Context

A Vault item has only come from an upload, and no route changes its text. The owner asked for
items made from a chat, editable and versioned "like Claude does". `crates/files/AGENTS.md`
fixes rules a version scheme must not break: an item is one `FileItem` node (metadata only)
beside a `Document`; text lives in sealed `Source` nodes derived from the document; ingest, the
catalog and the content index follow `Item::sources`; personal and thread items are never
ingested; erasure shreds every source and blanks the node; a label is only added by someone
cleared for it. Two more facts shape the design: `Item`, `FilesError` and `Limits` are matched or
built by other crates (an exhaustive `match` on `FilesError` sits in `ko-api`), and the graph
has no way to retract a claim while keeping its source readable.

## Decision

1. **Current text is the item's sources, as today; every version's exact text is a vault secret.**
   A save chunks the new text into new `Source` nodes (fresh ids per version, `derived_from` the
   document, the item's labels and scopes, no author) and makes them `Item::sources`. Each version
   also seals its exact text as a vault secret `ver:<item>:<rev>` (`rev` random per save, so two
   racing saves never share a secret). Exact text is what editors and charts need: chunks are
   trimmed and re-joined, which would corrupt CSV and JSON. `Files::text` and `download` of a
   document return the current secret's text.
2. **Superseded sources are erased, not kept.** After a save commits, the previous version's
   sources go through `Graph::erase_source_for(.., ErasureOrigin::File(item))`: their claims are
   retracted (nothing from old text stays asserted, a racing ingest of them is refused by the graph
   as for any erased source) and the purge reaches history. Earlier versions stay readable from
   their secrets. The ids to erase are written to the item in the same commit (`retired`) and
   cleared after, so a crash between the two is finished by the next save or erase, and
   `held_sources` keeps repair from ingesting them meanwhile.
3. **Version metadata is on the item node** (`doc`: kind, current number, per version: number,
   author, time, note, size, secret id, origin). The versions list is one node read plus one
   marker read per distinct author, never a text read. Uploads of a text type get this record on
   the first edit, with the upload's extracted text sealed as version 1 (the bytes stay as
   uploaded and still erase with the item). Binary types are refused (422).
4. **Rules.** A save needs `base_version` equal to the current number, checked on the head the
   commit is pinned to (so a lost head race re-checks): else 409 `version_conflict` with the
   current number. Restore saves the old text as a new version (history is never rewritten).
   Who may save: a team-edit right does not exist in this crate (team members read, only the
   uploader or an admin share, relabel or erase), so only the item's owner and admins who can read
   it may save. Labels: `require_labels_held` as at upload. Text limit is `Limits::max_text_bytes`.
   At most 200 versions stay readable (`Files::with_max_versions`): saving the 201st deletes the
   oldest secret and drops its row; its number is kept as `dropped_through`, read as 410.
5. **Origin and people.** A document made from a chat keeps `{thread, message}` on the item; it is
   shown only to a reader whose own view can read the thread node, so a private thread's id is
   never given to the others (they see `origin: null`). Erasing the item shreds every version's
   secret and sources. Erasing a person blanks the author and note of the versions they wrote:
   reads mask them at once (the person's erased marker), and `Files::erase_person_authorship`
   rewrites the nodes under an erasure mark so the purge reaches older stored versions.

## Consequences

- Nothing new in `FilesError`, `Item` or `Limits`: a separate `DocError` carries the new refusals,
  so `ko-api`'s exhaustive match and `ko-worker`'s wrapper compile unchanged.
- Each save is 1 commit for the version plus one per superseded source and one to clear `retired`;
  a long document costs as many erase commits as it has chunks. Every save re-ingests the whole
  text (the model reads it all again), as a replaced upload would.
- A chart is ingested as its JSON text like any document; it adds little. A crash between a save's
  commit and the end of its erases leaves old sources live until the next save or the item's erase
  reads `retired`; `held_sources` keeps them from being ingested meanwhile. No background sweep exists yet.
- Edited uploads lose nothing but are served as text afterwards (`content` returns the current text).

## Alternatives considered

- *Every version as sources, old ones kept*: old text stays asserted and ingestable, and the
  graph cannot retract claims without shredding. Rejected.
- *A node per version*: the list would read every node, and a node per version is another type
  for the catalog and erasure to know. Rejected for the single-node list.
- *Flag old claims `Superseded` by hand*: a second retraction path with none of the purge,
  and a racing ingest could assert them again. Rejected.
