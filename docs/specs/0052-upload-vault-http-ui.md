# 0052: The upload vault over HTTP, MCP, Slack and in the UI

Wave 22. Part B of spec 0051 (read it first: decisions 1 to 9 hold). Depends on 0051 part A
and 0048.

## Files you own

- `crates/api/**`, `apps/ui/**`
- `crates/slack/**` (files shared with the bot)
- `crates/control/src/**` only to add a `TranscriptionSeconds` metric (additive), and the
  one call in `crates/files` / `crates/worker` that records it
- `crates/worker/AGENTS.md`, `crates/answer/AGENTS.md` (document what part A added; its
  report is summarised in `crates/files/AGENTS.md`)

Code against `ko_files::Files` and the `TenantRuntime` functions `upload_file`, `share_file`,
`relabel_file`, `erase_file`, `chat_ask_with_files`, `files()` as they are. Do not change
their signatures.

## Routes

| Route | What |
|---|---|
| `POST /v1/files` | multipart: `file`, `placement` (`personal`, `team:<id>`, `company`, `interview:<id>`, `thread:<id>`), optional `labels`. 201 with the item; 200 with `duplicate: true` for known bytes. Size is refused from `Content-Length` before the body is read, and again while streaming. |
| `GET /v1/files?placement=&q=&cursor=` | items the caller can read, newest first, paged |
| `GET /v1/files/{id}` | item, extraction state, perceptions, where it is attached (only targets the caller can read), who can see it |
| `GET /v1/files/{id}/text` | extracted text |
| `GET /v1/files/{id}/content` | the original bytes. `Content-Disposition: attachment` always, `X-Content-Type-Options: nosniff`, the detected type (never the declared one), and a `Content-Security-Policy: sandbox` header: an uploaded HTML or SVG file must never run in the app's origin. |
| `POST /v1/files/{id}/perceptions` | `{text, scope}` |
| `POST /v1/files/{id}/share` | `{placement}`; widening only |
| `PUT /v1/files/{id}/labels` | |
| `DELETE /v1/files/{id}` | erase (uploader or admin) |
| `POST /v1/threads/{id}/ask` | gains `attachments: [item ids]` (uses `chat_ask_with_files`); turn payloads list their attachments, with `hidden: n` for ones the reader may not see |
| `POST /v1/interviews/{id}/attachments` | attach an item to an interview (the interviewee) |
| `POST /v1/conflicts/{id}/evidence` | attach an item as evidence, optionally for one side |

An item the caller cannot read is 404, never 403. Every mutating route writes an audit
entry (ids and sizes, never names of files the reader could not see, never content). Map
`RuntimeError::Files` and `NoVault` to real responses (413, 415, 404, 409, 501) instead of
500. Uploads count against a per-tenant storage quota `KO_QUOTA_STORAGE_BYTES`.

MCP tools: `list_files`, `read_file` (extracted text), `attach_file`; same access rules.

Slack: a file shared with the bot in a direct message is fetched with the bot token,
uploaded as Personal for the mapped person and attached to that conversation's thread;
in a channel the bot answers that files are only accepted in a direct message.

## UI

Follow the design system of spec 0031 and the existing screens.

- **Vault** in the navigation: list with search, filters (mine, shared with me, company, by
  type), an upload control (nsh `Picker.pickFiles`; drag and drop only if nsh supports it;
  say which), per-row state ("Reading…", "Ready", "No text found", "Could not be read: why").
- **Item page**: title, type, size, who added it, who can see it (plain words, with the
  "Share with a team / the company" action and its confirmation), sensitivity labels,
  extracted text (collapsed after 40 lines), perceptions with their authors and an "Add
  your view" box that says views are attributed and are not treated as facts, where it is
  attached, the knowledge drawn from it (claims citing its sources), download, and "Erase"
  with the same irreversible-action confirmation as sources.
- **Chat composer**: an attach control (pick from the Vault or upload); attached items are
  chips on the turn; in the evidence panel an attachment the answer used is listed as
  "A1 · file name" beside the numbered sources. A hidden attachment shows as "An attachment
  you don't have access to".
- **Interview reply box**: the same attach control; the transcript shows "Shared a file: name".
- **Conflict page**: "Add evidence" for a side.
- Empty states and errors say what happened and what to do, in sentences.

## Acceptance tests

`crates/api/tests/files.rs`: `upload_list_get_text_and_download_round_trip`,
`download_is_an_attachment_with_nosniff_sandbox_and_the_detected_type`
(an HTML file declared as `image/png`), `oversize_is_413_before_the_body_is_read`,
`unreadable_item_is_404_everywhere_including_attach`, `perception_is_listed_with_its_author`,
`share_widens_and_then_others_can_read_and_cite`, `ask_with_attachment_cites_it_and_lists_it_on_the_turn`,
`thread_reader_without_access_sees_a_hidden_attachment_count`, `erase_removes_bytes_text_and_claims`,
`storage_quota_is_enforced`, `mcp_file_tools_follow_the_same_access`, `audit_entries_carry_no_content`.
`crates/slack/tests`: `dm_file_becomes_a_personal_item_attached_to_the_conversation`,
`channel_file_is_refused_politely`.
UI: mock tests for the Vault list, upload states, item page (share, perception, erase),
composer attach and hidden attachment; real-server tests for upload-then-ask-with-attachment
and for share-then-another-person-cites (extend `ko-server-scripted` as needed).
