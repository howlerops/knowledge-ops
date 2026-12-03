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
