# ko-files

The upload vault: files as evidence (spec 0051, Part A). Read the root `AGENTS.md` first.

## Commands

    cargo test -p ko-files
    cargo clippy -p ko-files --all-targets -- -D warnings

## Invariants

- Every function takes a `&TenantCtx`. Reads go through `Graph::view` as the caller; writes that
  must not depend on the caller's clearance are made as the system on the caller's behalf
  (`tx_on_behalf*`) after this crate checked the right to the act.
- An item is one `FileItem` node (metadata only) beside a `Document`; the bytes are sealed in the
  vault (`file:<id>` secrets), the text is in sealed `Source` nodes (`SourceKind::Upload`,
  `derived_from` the document). Labels and scopes of the node are the item's labels and scopes.
- File type comes from content (`detect.rs`); the name only separates text subtypes.
- Parsers (`parse.rs`) run on a blocking thread behind `guarded`: a panic or a parser that runs
  past `Limits::parse_timeout` is a `Failed` extraction, never a crash. Limits: upload size,
  extracted text size, zip expansion ratio and entry sizes, PDF pages. A file that exceeds one is
  `Failed`, not truncated. Fixtures are hand-made (`testdata/make_fixtures.py`).
- Audio is sent to a speech-to-text provider only when the tenant is not regulated or the
  provider is self-hosted or covered; otherwise it is stored with `Extraction::None`.
- Personal and thread items are never ingested (`held_sources`); crash repair skips them.
- Duplicate detection is a keyed HMAC of the bytes under a per-tenant vault secret, kept on the
  node and removed on erasure.
- Erasure leaves a tombstone node (id, labels, scopes, time) because edges forbid deleting a
  node; the document is blanked; perception sources are erased with the item's.
- Team scopes are not enforced by policy, so `Files` filters team items itself (`visible`).
- A label may only be added (at upload or by relabelling) by someone cleared for it
  (`FilesError::LabelNotHeld`). A read has no exception for the uploader, so a file under a label its
  uploader lacks would disappear from their list and they could not erase it (spec 0065). Removing
  a label still needs clearance (`NotCleared`).

- Erase (spec 0068): `erase` goes through `Graph::erase_source_for(.., ErasureOrigin::File(item))` and
  adds the file's `ErasureMark` (blanked: item, document) to its own commit, so the purge removes the
  name, metadata, claims and perceptions from history.

## Listing, filters and content search (spec 0194, `search.rs`)

- `Files::search(ctx, &FileQuery) -> FilePage` answers `GET /v1/files`: owner, placement, type, since/until,
  status, name, sort, cursor (`FilePos`), `total` and the content search. `Files::list` is unchanged (it reads
  and decodes every visible item; the quota, MCP and older callers use it).
- File records are `FileItem` nodes in the tenant's graph store; their text is sealed `Source` nodes, so the
  graph's text index (which indexes node property strings) holds file names but not file text.
- Two derived structures per tenant per process, inside `Files` (shared by clones, rebuilt when absent, never
  persisted): the **catalog** (one small `Entry` per item: time, lower-cased name, size, type group, reading
  state, uploader, placement, labels, scopes, source ids) and, from the first content search on, a **content
  index** (`TantivyTextIndex::in_memory`, one document per item with extracted text; words only, never stored).
- Both follow `main` with `ko_index::changes_since` (the log walk of spec 0146): a search reads only the nodes
  that changed since the catalog's commit; the first search lists the `FileItem` type once.
- Permission: the catalog decides readability with the graph's own `Authorizer::authorize_node` on a node
  carrying the item's labels and scopes, plus `visible` (team rule); the page's records are then read again
  through the caller's `View::nodes` (one `get_nodes` call), which decides again. Text is only read for items
  on the returned page (snippet), from the sources as they are now.
- Content = every word of the query in the item's text (`TextIndex::search_all`), whole words, case-folded.
  Name = substring of the lower-cased name, as before. A name match wins over a content match for `Match`.
- Erasure: a tombstone drops the item from the catalog and `purge`s its words from the content index
  (`Files::erase` does it at once in this process; another process at its next search). A purge that cannot
  prove the files are rewritten clears and rebuilds the content index.
- Tests: `tests/search.rs` (content, permissions, erasure, every filter against `list`, reads of a page of 50
  out of 5,000 with a counting store).

## Documents and versions (spec 0205, ADR 0021, `docs.rs`, `tests/documents.rs`)

- A document is a `FileItem` with `doc: Option<DocBody>` (kind, version, `dropped_through`, version rows,
  origin, `retired`). Uploads of text types get the record on their first edit (extracted text sealed as v1).
- Current text = the item's sources (ingest follows these). Each version's exact text is a vault secret
  `ver:<item>:<rev>`; `text()`/`download()` return it when `doc` is set.
- A save writes new sources and a new version row in one commit pinned at the head (`base_version` is
  re-checked on a head race), then erases the superseded sources (`erase_source_for`, claims retracted).
  The ids to erase are in `retired` in the same commit; `held_sources` keeps them out of ingest.
- The create commit has empty `derived_from` on purpose: the graph deletes a node whose creating commit's
  sources are all erased.
- At most `max_versions` (default 200) rows are kept; the oldest secret is deleted and its row dropped,
  `dropped_through` makes reading it `DocError::VersionGone`. `Files::erase` deletes every version secret.
- `Files::erase_person_authorship` scrubs author and note under an `ErasureMark`; reads mask them at once.
- Errors are `DocError` (wraps `FilesError`); `FilesError` is unchanged.

## Documents by origin and list fields (spec 0211, `search.rs`, `tests/origin.rs`)

- `FileQuery::origin_thread` keeps the items whose `doc.origin.thread` is that thread. The catalog `Entry` holds the
  origin, so the filter reads no record. The caller's right to read the thread is checked once (`View::node`); if they
  cannot, the page is empty with `total` 0 (same as for no documents).
- `FileHit::doc` is a `DocState` (kind, version, editable, origin) for every hit, from the page's own records. The origin
  is kept only when the caller can read its thread: the threads of the page's origins are read in the same `View::nodes`
  call as the page (one call, one record per distinct thread, never one per row). `may_edit_by` and `kind_from` in
  `docs.rs` are the one rule `doc_state` and the catalog share.

## Video (spec 0214, `media.rs`, `chunks.rs`, `video.rs`, `uploads.rs`, `tests/video.rs`)

- A video's bytes are sealed under the item's own key (`file:<id>`) in 4 MiB chunks on the media volume
  (`<KO_VAULT_DIR>/media/blobs/<tenant>/<item>/c-%08d`, key frames `f-%04d`), not as vault secrets. Each chunk's
  envelope names its place, so chunks cannot be swapped. `item.chunked` says the bytes live there; `download`,
  `reader` (byte ranges, chunk by chunk) and erase all go through `ChunkStore`.
- Erasing shreds the key first (every chunk and frame is unreadable at once), then removes the item's chunk dir.
- `ffmpeg` runs only as a child process (`kill_on_drop`, a deadline on every step) on a plaintext copy in a job dir
  under `<media>/tmp/job-<pid>-<uuid>`, removed on drop; leftovers older than 6 h are swept. One video job per
  process (`lane()`); `begin_media_job` / `media_jobs_running` feed the idle exit in ko-api.
- Audio goes to `SpeechToText` in WAV parts of `MediaConfig::part` (10 min) so memory stays bounded; segments are
  moved onto the video's clock and grouped by `timed_paragraphs`. The text carries `[m:ss]` markers (second
  precision); `parse_marker` reads them back for search snippets and `match.at_ms`. Do not change
  `Transcript.segments`.
- Frames are always taken (scene change, at most one per `frame_gap`, at most `max_frames`) and never described
  unless the workspace's `describe_frames` is on (admins only) and a `FrameDescriber` is set.
- Uploads in parts (`uploads.rs`) write parts straight as chunks; `UploadError` is separate because `FilesError`
  is matched exhaustively in ko-api. A begin that declares a video is held to `video_cap`, anything else to the
  per-file limit; `complete_upload` checks plan, labels, cap and quota again.
- Tests make their fixtures with `ffmpeg` and print SKIPPED without it; CI installs it.

## Disk, parts and progress (spec 0216, `space.rs`, `video.rs`, `uploads.rs`, `tests/space.rs`)

- Free space: `check_space(ctx, incoming)` refuses bytes that would leave the volume of the media
  directory under `MediaConfig::min_free_bytes` (`KO_MIN_FREE_MB`, 300 MB; 0 is off). What the
  tenant's open uploads in parts still owe counts as used. A probe that cannot read the disk lets
  the write through. Tests inject a number with `with_free_space_probe`; never the real disk.
  `begin_upload`, `put_part` and a non-video `complete_upload` refuse with `UploadError::NoSpace`;
  a video or long recording that cannot be copied is recorded `Failed` with plain words.
  `FilesError` has no such variant (ko-api matches it exhaustively): the one-request upload is
  checked by the route.
- Open uploads (`open_upload_bytes`) count against the storage quota at their declared size, after
  expired ones are swept.
- The plaintext copy a video or audio is read from exists only in a job dir, which is removed on
  drop; the first media job of a process and `sweep_media_leftovers` (the tick) remove the job
  dirs of dead processes whatever their age.
- `extract` = `prepare_extract` (slow, writes nothing to the graph) + `record_extract` (one pinned
  commit after reading the item again: an erased item gets nothing). The worker runs the first
  without the lane.
- Videos and audio longer than one part keep their progress (`Part::Progress`, sealed under the
  item key beside the chunks: shredding the key erases it): segments, next part, frames, and the
  failures of the part that failed. A retry starts at that part; three failures of one part in a
  row fail the item. The progress is removed once the result is recorded or given up.
- Stuck items: `stuck_items`, `note_requeued` (counted on the item, at most `MAX_REQUEUES`) and
  `give_up` (Failed with a reason). The worker decides which have no job.

## Shared entries (spec 0235, ADR 0025, `entries.rs`)

- An entry is a written document with `Item::entry` set. `Item::is_ingested()` is the only question to
  ask before queueing an item's text for a model; `Placement::is_ingested` alone is wrong for entries.
- `rev` comes from one counter node per workspace (`Revs`). Any commit that writes the item node of an
  entry with something a reader sees must `bump` it and `store` the counter in the same commit: today
  the create, `write_version`, `rewrite_entry`, `erase` and `erase_person_authorship`. A new write path
  that forgets is a change Laelaps never hears of. `clear_retired` changes nothing a reader sees.
- The node carries `shared_entry: true`, also as a tombstone (with `entry_rev`), so one by-property
  read finds every entry, erased ones too.
- Entries have no labels (`FilesError::EntryLabels`): a label would hide one without a row in the list.
