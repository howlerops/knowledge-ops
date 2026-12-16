# 0233: MCP saves a document or an image to the caller's own Vault

- **Wave:** 122
- **Crate:** `ko-api`
- **Depends on:** 0018 (MCP), 0052 (uploads), 0217 (personal MCP tokens and limits), 0021-era
  Vault documents (`/v1/files/documents`)
- **Plan reference:** `docs/adr/0024-desktop-computer-use-with-deskdive.md` rule 2

## Goal

An agent connected with a person's MCP token can save what it found (for example on a desktop
app's screen, through DeskDive) into that person's own Vault, as a markdown document or an
image, so extraction reads it with the person's permissions. Nothing saved this way is shared.

## Files you own

`crates/api/src/mcp.rs`, `crates/api/src/files.rs` (only to expose the existing document and
upload paths to `mcp.rs`), `crates/api/tests/mcp_save.rs` (new), this spec, `work/items/0233.toml`.

## Public API (contract)

Two MCP tools added to `tools/list`:

- `save_document { name: string (1..=MAX_NAME_CHARS), text: string (markdown, <= 256 KiB),
  labels?: string[] (<= 32), source?: string (<= 500 chars, e.g. "Screen of <app>, 2026-12-16") }`
  returns `{ id, name, placement: "personal" }`.
- `save_image { name: string, mime: "image/png" | "image/jpeg", data: string (base64, decoded
  <= 700 KiB), document?: string (UUID of a document the caller just saved), labels?: string[] }`
  returns `{ id, name, placement: "personal" }`.

## Behaviour

1. Both tools act as the token's owner and save in the `personal` placement only. Neither takes
   a placement, scope or share argument; unknown arguments are refused (`additionalProperties`
   false).
2. Labels must be ones the caller may use, checked by the same parser as the Vault screen.
3. Same storage quota (`quota::enforce_storage`), erasure refusal and per-person limits as the
   HTTP routes; a refusal is a tool error with the same words.
4. `save_image` checks the decoded bytes' magic number matches `mime`; anything else is refused.
   The image goes through the existing upload path, so perception runs on it as on any upload.
5. `document` must be a document the caller owns; the image is then linked from it (appended
   markdown image reference); otherwise refused and nothing is saved.
6. `source` is kept as the document's note and shown in the Vault as where it came from.
7. Each call is written to the audit log like other MCP calls, with the tool name and file id,
   never the text or image.
8. Tool descriptions say the saved item is private to the caller until they share it in the app.

## Acceptance tests

`mcp_save_document_lands_in_personal_placement`, `mcp_save_document_refuses_a_placement_argument`,
`mcp_save_respects_storage_quota`, `mcp_save_refused_for_an_erased_person`,
`mcp_save_image_checks_mime_and_size`, `mcp_save_image_links_to_own_document_only`,
`mcp_saved_items_are_unreadable_by_other_members`, `mcp_tools_list_includes_save_tools`,
`mcp_save_is_audited_without_content`.

## Out of scope

Sharing, moving, editing or deleting over MCP. Shared placements. Video or audio. Anything about
DeskDive itself.
