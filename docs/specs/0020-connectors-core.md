# 0020: Connectors: trait, sync engine, GitHub

- **Wave:** 7 (M2)
- **Crate:** `ko-connectors` (closed)
- **Depends on:** 0006 models (HTTP conventions), 0008 graph
- **Plan reference:** `docs/PLAN.md` section 5.2

## Goal

"Easy data": pull content from external systems into the graph as Documents and Sources,
incrementally and idempotently, carrying the source system's restrictions as sensitivity
labels. The ingest pipeline (0014) then extracts claims from the new sources exactly as it
does for interview replies. This spec delivers the contract every connector implements, the
engine that syncs any connector, and the first connector (GitHub issues and pull requests).

## Files you own

- `crates/connectors/**`

Dependencies: `ko-kernel`, `ko-store`, `ko-graph`, `serde`, `serde_json`, `thiserror`,
`chrono`, `async-trait`, `tokio`, `sha2`, `hex`, `uuid` (v5) from the workspace, and
`reqwest` (`default-features = false`, features `json`, `rustls-tls`). Dev: `wiremock`.

Layout: `src/lib.rs` (re-exports and `pub mod` for each connector), `src/item.rs`,
`src/sync.rs`, `src/http.rs` (shared client helpers), `src/github.rs`. Later specs add one
file per connector (`slack.rs`, `notion.rs`, `gdrive.rs`, `jira.rs`, `linear.rs`); leave
`lib.rs` easy to extend.

## Public API (contract)

```rust
/// One piece of external content, normalised.
pub struct ExternalItem {
    pub external_id: String,          // stable id within the connector, e.g. "acme/api#issue/42"
    pub kind: SourceKind,             // Issue, PullRequest, Message, DocumentChunk, ...
    pub title: Option<String>,
    pub uri: Option<String>,
    pub text: String,                 // plain text or markdown
    pub language: String,             // BCP 47; "und" when unknown
    pub author_email: Option<String>,
    pub updated_at: DateTime<Utc>,
    pub container: Option<String>,    // repo, channel, project, folder
    pub restricted: bool,             // not visible to the whole workspace in the source system
    pub deleted: bool,                // tombstone: content was removed at the source
}
pub struct Page { pub items: Vec<ExternalItem>, pub next_cursor: Option<String>, pub done: bool }

#[async_trait] pub trait Connector: Send + Sync {
    /// Lowercase identifier, e.g. "github". Used in labels, ids and `Cause::Connector`.
    fn name(&self) -> &'static str;
    /// Items changed since `cursor` (None = from the beginning), oldest first, one page.
    async fn pull(&self, cursor: Option<&str>) -> Result<Page, ConnectorError>;
}

pub struct SyncConfig {
    pub scope: ScopeId,               // scope the content lands in
    pub max_pages: usize,             // 10 per run
    pub chunk_chars: usize,           // 2000
}
pub struct SyncReport {
    pub new_sources: Vec<SourceId>,   // to hand to the ingest pipeline
    pub documents_created: usize, pub documents_updated: usize,
    pub unchanged: usize, pub shredded: usize,
    pub cursor: Option<String>, pub done: bool,
}
pub struct SyncEngine { /* Graph */ }
impl SyncEngine {
    pub fn new(graph: Graph) -> Self;
    /// Pulls up to `max_pages` pages from the stored cursor and writes them to `main`.
    /// `ctx` must be a system ctx.
    pub async fn sync(&self, ctx: &TenantCtx, connector: &dyn Connector, config: &SyncConfig,
                      now: DateTime<Utc>) -> Result<SyncReport, ConnectorError>;
    pub async fn cursor(&self, ctx: &TenantCtx, connector: &str) -> Result<Option<String>, ConnectorError>;
}
/// The label put on restricted content of a connector: `restricted:<name>`.
pub fn restricted_label(connector: &str) -> Label;
/// Splits text into chunks of at most `max_chars`, preferring paragraph then sentence breaks.
pub fn chunk(text: &str, max_chars: usize) -> Vec<String>;

pub struct GitHubConnector;
impl GitHubConnector {
    pub fn new(token: impl Into<String>, repo: impl Into<String> /* "owner/name" */) -> Self;
    pub fn with_base_url(self, url: impl Into<String>) -> Self;   // default https://api.github.com
    pub fn private_repo(self, yes: bool) -> Self;                 // marks every item restricted
}
impl Connector for GitHubConnector;

#[derive(Debug, thiserror::Error)]
pub enum ConnectorError { Http(String), Status { status: u16, body: String }, RateLimited { retry_after_secs: Option<u64> },
                          InvalidResponse(String), Graph(#[from] GraphError), Store(#[from] StoreError),
                          Kernel(#[from] KernelError), UnknownScope(ScopeId) }
```

## Behaviour

**Sync engine**

1. Each item maps to one `Document` node with a deterministic id (UUID v5 of
   `"<connector>:<external_id>"`), `connector = name()`, title and uri from the item, and to
   one `Source` per chunk of its text with a deterministic id (UUID v5 of document id, chunk
   index and the SHA-256 of the chunk text), `kind` = the item's kind, `captured_at` = the
   item's `updated_at`, `content: Inline { text, language }`, and a `derived_from` edge from
   the source to the Document.
2. `author` = the Person whose `email` equals `author_email` (case-insensitive), else none.
3. Labels: `restricted_label(name())` on the Document and its Sources when the item is
   restricted, none otherwise. Scopes: `config.scope` (must exist, else `UnknownScope`).
4. **Idempotent.** An item whose chunks all already exist is `unchanged` and writes nothing.
   A changed item writes the new chunks (returned in `new_sources`) and counts as updated;
   chunks that no longer appear have their content replaced by `Shredded { at: now }`.
5. **Deletion.** An item with `deleted: true` shreds all of its Sources (counted in
   `shredded`) and keeps the Document as a tombstone. Unknown deleted items are ignored.
6. One commit per page with `Cause::Connector { name }`; no commit for a page that changes
   nothing. After each page the connector's cursor is stored on an internal node (type
   `ConnectorState`, label `internal`, deterministic id per connector name) in the same
   commit, so a crash resumes from the last committed page.
7. Stops when a page reports `done`, has no `next_cursor`, or `max_pages` is reached.
   `SyncReport.cursor` is the cursor to resume from.
8. A connector error stops the run and is returned; pages already committed stay.
9. `chunk` never splits inside a UTF-8 character, never returns an empty chunk, and
   rejoining the chunks loses no non-whitespace text.

**GitHub**

10. `pull` calls `GET {base}/repos/{repo}/issues?state=all&sort=updated&direction=asc&per_page=50`
    with `since=<cursor>` when the cursor is set, headers `Authorization: Bearer <token>`,
    `Accept: application/vnd.github+json`, `X-GitHub-Api-Version: 2022-11-28`, and a
    `User-Agent`. Entries with a `pull_request` key are `PullRequest`, others `Issue`.
    `external_id` = `"<repo>#<number>"`; text = title, a blank line, then body; `uri` =
    `html_url`; `container` = repo; `author_email` = none (GitHub does not return it).
11. `next_cursor` = the largest `updated_at` on the page (RFC 3339); `done` when the page has
    fewer than 50 entries. A page whose items all equal the cursor timestamp and is full
    advances the cursor by one second to avoid looping.
12. `403`/`429` with `x-ratelimit-remaining: 0` or a `retry-after` header is `RateLimited`;
    other non-2xx is `Status`. The token never appears in `Debug` output or errors.

## Acceptance tests

In `crates/connectors/tests/` (a scripted in-test `Connector` for the engine; `wiremock` on
127.0.0.1 for GitHub; no external hosts):

- `chunk_properties` (9)
- `sync_creates_documents_sources_and_edges` (1, 2, 3)
- `sync_is_idempotent` (4), `sync_updates_changed_items_and_shreds_old_chunks` (4)
- `sync_deleted_item_shreds_sources` (5)
- `sync_restricted_items_are_labelled_and_hidden_from_uncleared_view` (3)
- `sync_stores_cursor_per_page_and_resumes` (6, 7)
- `sync_error_keeps_committed_pages` (8)
- `sync_requires_system_ctx_and_known_scope`
- `github_request_shape_and_mapping` (10), `github_cursor_and_done` (11),
  `github_rate_limit_and_errors` (12), `github_token_not_leaked` (12)

## Out of scope

Running extraction (the caller passes `new_sources` to the ingest pipeline), OAuth flows and
credential storage, webhooks, comments and reviews, other connectors.
