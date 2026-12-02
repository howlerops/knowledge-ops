//! Notion pages, read through the search and block-children endpoints.
//!
//! Unverified against the real service until run with a real token: the request and
//! response shapes follow the public Notion API (version 2022-06-28) and are tested only
//! against an in-process mock. Notion's API does not expose page sharing, so every item is
//! `restricted` unless the connector is built with `restricted(false)`.

use std::fmt;

use chrono::{DateTime, SecondsFormat, Utc};
use ko_kernel::SourceKind;
use serde::{Deserialize, Serialize};

use crate::http;
use crate::item::{Connector, ConnectorError, ExternalItem, Page};

const SEARCH_PAGE_SIZE: u32 = 25;
const BLOCK_PAGE_SIZE: u32 = 100;
const MAX_BLOCK_PAGES: usize = 5;
const NOTION_VERSION: &str = "2022-06-28";
const DEFAULT_BASE: &str = "https://api.notion.com";

/// Pulls pages of one Notion workspace, as visible to the integration token.
pub struct NotionConnector {
    token: String,
    base_url: String,
    restricted: bool,
    client: reqwest::Client,
}

impl fmt::Debug for NotionConnector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NotionConnector")
            .field("token", &"[redacted]")
            .field("base_url", &self.base_url)
            .field("restricted", &self.restricted)
            .finish()
    }
}

impl NotionConnector {
    pub fn new(token: impl Into<String>) -> Self {
        Self {
            token: token.into(),
            base_url: DEFAULT_BASE.to_owned(),
            restricted: true,
            client: http::client(),
        }
    }

    pub fn with_base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = url.into();
        self
    }

    /// Marks every item restricted (the default, fail-closed) or not.
    pub fn restricted(mut self, yes: bool) -> Self {
        self.restricted = yes;
        self
    }
}

/// The cursor: the watermark of the pass in progress, the search cursor for its next
/// page, and the largest `last_edited_time` seen so far in the pass.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    watermark: Option<String>,
    search: Option<String>,
    max: Option<String>,
}

#[derive(Deserialize)]
struct SearchReply {
    results: Vec<Hit>,
    #[serde(default)]
    has_more: bool,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
struct Hit {
    id: String,
    url: Option<String>,
    last_edited_time: String,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    in_trash: bool,
    #[serde(default)]
    properties: std::collections::HashMap<String, Property>,
}

#[derive(Deserialize)]
struct Property {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    title: Vec<RichText>,
}

#[derive(Deserialize)]
struct RichText {
    #[serde(default)]
    plain_text: String,
}

#[derive(Deserialize)]
struct BlockList {
    results: Vec<serde_json::Value>,
    #[serde(default)]
    has_more: bool,
    next_cursor: Option<String>,
}

fn rfc3339(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn parse_time(raw: &str) -> Result<DateTime<Utc>, ConnectorError> {
    DateTime::parse_from_rfc3339(raw)
        .map(|t| t.with_timezone(&Utc))
        .map_err(|e| ConnectorError::InvalidResponse(format!("bad timestamp {raw:?}: {e}")))
}

fn parse_opt_time(raw: Option<&str>) -> Result<Option<DateTime<Utc>>, ConnectorError> {
    raw.map(parse_time).transpose()
}

fn plain_text(parts: &[RichText]) -> String {
    parts.iter().map(|p| p.plain_text.as_str()).collect()
}

/// One line of text for a block: the `plain_text` of its `rich_text` entries. Blocks
/// without rich text (dividers, images, ...) give an empty line.
fn block_line(block: &serde_json::Value) -> String {
    let rich = block
        .get("type")
        .and_then(serde_json::Value::as_str)
        .and_then(|kind| block.get(kind))
        .and_then(|body| body.get("rich_text"))
        .and_then(serde_json::Value::as_array);
    let Some(rich) = rich else {
        return String::new();
    };
    rich.iter()
        .filter_map(|r| r.get("plain_text").and_then(serde_json::Value::as_str))
        .collect()
}

impl NotionConnector {
    fn authed(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        req.bearer_auth(&self.token)
            .header("Notion-Version", NOTION_VERSION)
    }

    /// Fails on any non-2xx reply, mapping rate limits first.
    fn check(&self, reply: &http::Reply) -> Result<(), ConnectorError> {
        let secret = Some(self.token.as_str());
        if reply.is_success() {
            return Ok(());
        }
        Err(reply
            .rate_limited()
            .unwrap_or_else(|| reply.status_error(secret)))
    }

    fn invalid(&self, what: &str, err: serde_json::Error) -> ConnectorError {
        ConnectorError::InvalidResponse(http::redact(
            &format!("body is not {what}: {err}"),
            Some(self.token.as_str()),
        ))
    }

    /// The page's text, one line per first-level block, following at most
    /// `MAX_BLOCK_PAGES` pages of children.
    async fn body(&self, page_id: &str) -> Result<String, ConnectorError> {
        let secret = Some(self.token.as_str());
        let url = http::join(&self.base_url, &format!("/v1/blocks/{page_id}/children"));
        let mut lines: Vec<String> = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_BLOCK_PAGES {
            let mut query: Vec<(&str, String)> = vec![("page_size", BLOCK_PAGE_SIZE.to_string())];
            if let Some(c) = &cursor {
                query.push(("start_cursor", c.clone()));
            }
            let req = self.authed(self.client.get(url.clone()).query(&query));
            let reply = http::send(req, secret).await?;
            self.check(&reply)?;
            let list: BlockList =
                serde_json::from_str(&reply.body).map_err(|e| self.invalid("a block list", e))?;
            lines.extend(
                list.results
                    .iter()
                    .map(block_line)
                    .filter(|line| !line.trim().is_empty()),
            );
            match (list.has_more, list.next_cursor) {
                (true, Some(next)) => cursor = Some(next),
                _ => break,
            }
        }
        Ok(lines.join("\n"))
    }

    async fn item(
        &self,
        hit: Hit,
        updated_at: DateTime<Utc>,
    ) -> Result<Option<ExternalItem>, ConnectorError> {
        let title = hit
            .properties
            .values()
            .find(|p| p.kind == "title")
            .map(|p| plain_text(&p.title))
            .unwrap_or_default();
        let deleted = hit.archived || hit.in_trash;
        // Tombstones are emitted even without text, so the sync engine can remove them.
        let body = if deleted {
            String::new()
        } else {
            self.body(&hit.id).await?
        };
        let text = if body.trim().is_empty() {
            title.clone()
        } else if title.trim().is_empty() {
            body
        } else {
            format!("{title}\n\n{body}")
        };
        if !deleted && text.trim().is_empty() {
            return Ok(None);
        }
        Ok(Some(ExternalItem {
            external_id: hit.id,
            kind: SourceKind::DocumentChunk,
            title: (!title.trim().is_empty()).then_some(title),
            uri: hit.url,
            text,
            language: "und".to_owned(),
            author_email: None,
            updated_at,
            container: None,
            restricted: self.restricted,
            deleted,
        }))
    }
}

#[async_trait::async_trait]
impl Connector for NotionConnector {
    fn name(&self) -> &'static str {
        "notion"
    }

    async fn pull(&self, cursor: Option<&str>) -> Result<Page, ConnectorError> {
        let secret = Some(self.token.as_str());
        let state: State = match cursor {
            None => State::default(),
            Some(c) => serde_json::from_str(c).map_err(|e| self.invalid("a notion cursor", e))?,
        };
        let watermark = parse_opt_time(state.watermark.as_deref())?;
        let mut max = parse_opt_time(state.max.as_deref())?;

        let mut body = serde_json::json!({
            "filter": { "property": "object", "value": "page" },
            "sort": { "direction": "ascending", "timestamp": "last_edited_time" },
            "page_size": SEARCH_PAGE_SIZE,
        });
        if let Some(s) = &state.search {
            body["start_cursor"] = serde_json::Value::String(s.clone());
        }
        let url = http::join(&self.base_url, "/v1/search");
        let req = self.authed(self.client.post(url)).json(&body);
        let reply = http::send(req, secret).await?;
        self.check(&reply)?;
        let search: SearchReply =
            serde_json::from_str(&reply.body).map_err(|e| self.invalid("a search result", e))?;

        let mut items = Vec::new();
        for hit in search.results {
            let updated_at = parse_time(&hit.last_edited_time)?;
            max = max.max(Some(updated_at));
            if matches!(watermark, Some(w) if updated_at <= w) {
                continue;
            }
            if let Some(item) = self.item(hit, updated_at).await? {
                items.push(item);
            }
        }
        items.sort_by_key(|i| i.updated_at);

        if search.has_more {
            let Some(next) = search.next_cursor else {
                return Err(ConnectorError::InvalidResponse(
                    "has_more without next_cursor".to_owned(),
                ));
            };
            let next_state = State {
                watermark: watermark.map(rfc3339),
                search: Some(next),
                max: max.map(rfc3339),
            };
            return Ok(Page {
                items,
                next_cursor: Some(encode(&next_state)),
                done: false,
            });
        }

        // The listing has ended: the largest timestamp seen becomes the next watermark.
        let new_watermark = watermark.max(max);
        let done_state = State {
            watermark: new_watermark.map(rfc3339),
            search: None,
            max: None,
        };
        Ok(Page {
            items,
            next_cursor: Some(encode(&done_state)),
            done: true,
        })
    }
}

fn encode(state: &State) -> String {
    // Serialising plain strings and options cannot fail.
    serde_json::to_string(state).unwrap_or_default()
}
