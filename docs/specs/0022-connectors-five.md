# 0022: Connectors: Slack, Notion, Google Drive, Jira, Linear

- **Wave:** 8 (M2), five agents in parallel, one connector each
- **Crate:** `ko-connectors` (closed)
- **Depends on:** 0020
- **Plan reference:** `docs/PLAN.md` section 5.2

## Goal

Five more implementations of the `Connector` trait from 0020, each in its own file, each
tested against an in-process mock of the vendor API. The sync engine, labels and ingest are
already done; a connector only turns vendor responses into `ExternalItem`s and a cursor.

**Status of the API details below:** written from the lead's knowledge of these vendor APIs,
not checked against the live services (the build environment has no credentials). Every
connector is therefore *unverified against the real service* until someone runs it with a
real token; say so in the module doc comment.

## Files you own

Exactly one pair, named for your connector: `crates/connectors/src/<name>.rs` and
`crates/connectors/tests/<name>.rs`. Nothing else: not `lib.rs` (the lead has already added
`pub mod <name>;`), not `Cargo.toml`, not `AGENTS.md`, not `http.rs`. Four other agents are
writing the other connectors in this crate right now; a build may briefly fail in *their*
file. Run your own tests with `cargo test -p ko-connectors --test <name>` and retry after a
minute if another file is mid-edit.

## Common rules (all five)

1. Model the file on `crates/connectors/src/github.rs` and its test
   `crates/connectors/tests/github.rs`: use the helpers in `crate::http` (`client`, `join`,
   `send`, `Reply::rate_limited`, `Reply::status_error`, `redact`), a hand-written `Debug`
   that never shows the secret, `with_base_url` for tests, and `wiremock` on 127.0.0.1.
2. `name()` is the lowercase connector name given below.
3. `pull(cursor)` returns one page, oldest first, with `next_cursor` set so that calling
   again with it continues without gaps; re-delivering an item is harmless (the sync engine
   is idempotent), skipping one is a bug.
4. HTTP 429 (and vendor-specific rate-limit signals) is `RateLimited` with
   `retry_after_secs` from `Retry-After`; other non-2xx is `Status`; a body that does not
   parse is `InvalidResponse`. Secrets are redacted from every error.
5. `language` is `"und"`. Empty-text items are skipped.
6. Tests (in `tests/<name>.rs`), named `<name>_request_shape_and_mapping`,
   `<name>_pagination_and_cursor`, `<name>_rate_limit_and_errors`, `<name>_secret_not_leaked`,
   plus any connector-specific test named below. No test contacts an external host.
7. Verify with `cargo fmt -p ko-connectors` (your files), `cargo clippy -p ko-connectors
   --all-targets -- -D warnings` with no warnings in your files, and your tests passing.

## Slack (`slack`)

```rust
pub struct SlackChannel { pub id: String, pub name: String, pub private: bool }
pub struct SlackConnector;   // new(token, channels: Vec<SlackChannel>), with_base_url (default https://slack.com/api)
```
- For each configured channel in order: `GET {base}/conversations.history?channel=<id>&limit=200&oldest=<ts>&inclusive=false`
  (and `&cursor=<c>` when paging), header `Authorization: Bearer <token>`.
- A reply with `"ok": false` is `Status { status: 200, body: <error field> }`, except
  `"error": "ratelimited"` which is `RateLimited`.
- Messages arrive newest first: reverse them. Skip messages with a `subtype` (joins, bot
  noise) except `thread_broadcast`. `external_id` = `"<channel id>:<ts>"`; `kind` =
  `Message`; `text` = the message text; `title` = `"#<channel name>"`; `container` = channel
  name; `restricted` = the channel's `private`; `updated_at` from `ts` (seconds, fraction
  ignored); `uri` = none.
- `author_email`: look up `GET {base}/users.info?user=<id>` once per user per connector
  instance (cache in a mutex), reading `user.profile.email`; a failed lookup gives none.
- Cursor: a JSON object `{ "channel": <index>, "oldest": { "<channel id>": "<ts>" },
  "page": "<slack cursor or null>" }` serialised to a string. One `pull` reads one page of
  one channel; when a channel has no more pages (`has_more` false) its `oldest` becomes the
  newest `ts` seen and the index advances; `done` is true after the last channel.
- Extra test: `slack_walks_channels_and_resumes_per_channel`.

## Notion (`notion`)

```rust
pub struct NotionConnector;  // new(token), with_base_url (default https://api.notion.com), restricted(bool) default true
```
- `POST {base}/v1/search` with body `{ "filter": { "property": "object", "value": "page" },
  "sort": { "direction": "ascending", "timestamp": "last_edited_time" }, "page_size": 25,
  "start_cursor": <c>? }`, headers `Authorization: Bearer <token>`,
  `Notion-Version: 2022-06-28`.
- For each page with `last_edited_time` greater than the watermark: title = the plain text
  of the property whose `type` is `"title"`; text = title, blank line, then the page's
  first-level blocks from `GET {base}/v1/blocks/<page id>/children?page_size=100` (follow
  `next_cursor` up to 5 pages), taking `plain_text` of every `rich_text` entry of each block,
  one line per block. `external_id` = page id; `kind` = `DocumentChunk`; `uri` = `url`;
  `updated_at` = `last_edited_time`; `deleted` = `archived` or `in_trash`; `restricted` =
  the configured flag (Notion's API does not expose sharing; default is fail-closed).
- Cursor: JSON `{ "watermark": "<rfc3339>" | null, "search": "<start_cursor>" | null }`.
  While `has_more`, `next_cursor` carries the search cursor and the old watermark; when the
  listing ends, the watermark becomes the largest `last_edited_time` seen in the whole pass
  (keep the running maximum in the cursor as `"max"`), `search` is null and `done` is true.
- Extra test: `notion_reads_blocks_and_skips_pages_older_than_watermark`.

## Google Drive (`gdrive`)

```rust
pub struct GDriveConnector;  // new(access_token), with_base_url (default https://www.googleapis.com), restricted(bool) default true
```
- `GET {base}/drive/v3/files?orderBy=modifiedTime&pageSize=50&fields=nextPageToken,files(id,name,mimeType,modifiedTime,webViewLink,trashed,owners(emailAddress))&q=<q>`
  (and `&pageToken=<t>`), `Authorization: Bearer <token>`. `q` is
  `modifiedTime > '<watermark>'` when a watermark is set, otherwise omitted. Trashed files
  are requested too (do not filter them out) and map to `deleted: true`.
- Content by mime type: `application/vnd.google-apps.document` via
  `GET {base}/drive/v3/files/<id>/export?mimeType=text/plain`; `text/plain` and
  `text/markdown` via `GET {base}/drive/v3/files/<id>?alt=media`; every other type is
  skipped. A content fetch that fails with 403 or 404 skips that file (not an error).
- `external_id` = file id; `kind` = `DocumentChunk`; `title` = name; `uri` =
  `webViewLink`; `author_email` = first owner's email; `updated_at` = `modifiedTime`;
  `restricted` = the configured flag (default fail-closed).
- Cursor: JSON `{ "watermark": ..., "page": ..., "max": ... }` with the same watermark
  logic as Notion.
- Extra test: `gdrive_exports_docs_downloads_text_skips_other_types`.

## Jira (`jira`)

```rust
pub struct JiraConnector;    // new(base_url /* https://<site>.atlassian.net */, email, api_token), project(key) optional filter, restricted(bool) default false
```
- `GET {base}/rest/api/3/search/jql?jql=<jql>&maxResults=50&fields=summary,description,updated,reporter,project`
  (and `&nextPageToken=<t>`), HTTP Basic auth with email and token. `jql` is
  `[project = "<key>" AND ] updated >= "<yyyy-MM-dd HH:mm>" ORDER BY updated ASC`, without
  the `updated` clause on the first run.
- `description` is Atlassian Document Format (nested JSON): flatten to plain text by
  concatenating every `text` node depth-first, with a newline after each `paragraph`,
  `heading` and `listItem`. A null description is empty.
- `external_id` = issue `key`; `kind` = `Issue`; `title` = summary; text = summary, blank
  line, description; `uri` = `{base}/browse/<key>`; `author_email` =
  `fields.reporter.emailAddress` when present; `container` = `fields.project.key`;
  `updated_at` = `fields.updated` (format `2024-05-01T10:20:30.000+0000`; parse the offset).
- Cursor: JSON `{ "since": "<rfc3339>" | null, "page": "<nextPageToken>" | null, "max": ... }`;
  `done` when the response has no `nextPageToken` (or `isLast` is true), at which point
  `since` becomes the largest `updated` seen.
- Extra test: `jira_flattens_adf_description`.

## Linear (`linear`)

```rust
pub struct LinearConnector;  // new(api_key), with_base_url (default https://api.linear.app), restricted(bool) default false
```
- `POST {base}/graphql`, header `Authorization: <api key>` (no `Bearer`), body
  `{ "query": ..., "variables": { "after": <cursor|null>, "since": <rfc3339|null> } }` where
  the query asks `issues(first: 50, after: $after, orderBy: updatedAt, includeArchived: true,
  filter: { updatedAt: { gt: $since } })` for `nodes { id identifier title description url
  updatedAt archivedAt trashed creator { email } team { key } }` and
  `pageInfo { hasNextPage endCursor }`. When `since` is null the filter is omitted.
- A reply containing a top-level `errors` array is `Status { status: 200, body: <first
  error message> }`; an error whose `extensions.code` is `RATELIMITED` is `RateLimited`.
- Linear's `orderBy: updatedAt` returns newest first: sort the page oldest first.
  `external_id` = `identifier`; `kind` = `Issue`; `title` = title; text = title, blank
  line, description; `uri` = url; `author_email` = `creator.email`; `container` =
  `team.key`; `deleted` = `trashed == true`.
- Cursor: JSON `{ "since": ..., "after": ..., "max": ... }` with the same watermark logic.
- Extra test: `linear_graphql_errors_and_rate_limit`.

## Out of scope

OAuth flows and token refresh, webhooks, comments and thread replies, attachments,
permission mirroring beyond the `restricted` flag.
