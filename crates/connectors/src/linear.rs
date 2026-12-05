//! Linear issues, through the GraphQL API.
//!
//! Unverified against the real service until someone runs it with a real API key: the query
//! and field names follow the public schema as described in spec 0022.

use std::fmt;

use chrono::{DateTime, SecondsFormat, Utc};
use ko_kernel::SourceKind;
use serde::{Deserialize, Serialize};

use crate::http;
use crate::item::{Connector, ConnectorError, ExternalItem, Page};

const PAGE_SIZE: usize = 50;
const DEFAULT_BASE: &str = "https://api.linear.app";
const RATE_LIMITED: &str = "RATELIMITED";

/// Pulls issues of one Linear workspace.
pub struct LinearConnector {
    api_key: String,
    base_url: String,
    restricted: bool,
    client: reqwest::Client,
}

impl fmt::Debug for LinearConnector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinearConnector")
            .field("api_key", &"[redacted]")
            .field("base_url", &self.base_url)
            .field("restricted", &self.restricted)
            .finish()
    }
}

impl LinearConnector {
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            api_key: api_key.into(),
            base_url: DEFAULT_BASE.to_owned(),
            restricted: false,
            client: http::client(),
        }
    }

    pub fn with_base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = url.into();
        self
    }

    /// Marks every item restricted.
    pub fn restricted(mut self, yes: bool) -> Self {
        self.restricted = yes;
        self
    }
}

/// The pass state carried between pages. `since` is the watermark the pass filters on,
/// `after` the GraphQL cursor of the next page, `max` the newest `updatedAt` seen so far.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Cursor {
    since: Option<String>,
    after: Option<String>,
    max: Option<String>,
}

fn query(filtered: bool) -> String {
    let (decl, filter) = if filtered {
        (
            ", $since: DateTimeOrDuration",
            ", filter: { updatedAt: { gt: $since } }",
        )
    } else {
        ("", "")
    };
    format!(
        "query Issues($after: String{decl}) {{ issues(first: {PAGE_SIZE}, after: $after, \
         orderBy: updatedAt, includeArchived: true{filter}) {{ nodes {{ id identifier title \
         description url updatedAt archivedAt trashed creator {{ email }} team {{ key }} }} \
         pageInfo {{ hasNextPage endCursor }} }} }}"
    )
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(default)]
    errors: Vec<GqlError>,
}

#[derive(Deserialize)]
struct GqlError {
    message: String,
    extensions: Option<Extensions>,
}

#[derive(Deserialize)]
struct Extensions {
    code: Option<String>,
}

impl GqlError {
    fn is_rate_limited(&self) -> bool {
        self.extensions.as_ref().and_then(|e| e.code.as_deref()) == Some(RATE_LIMITED)
    }
}

#[derive(Deserialize)]
struct Response {
    data: Option<Data>,
}

#[derive(Deserialize)]
struct Data {
    issues: Connection,
}

#[derive(Deserialize)]
struct Connection {
    nodes: Vec<Node>,
    #[serde(rename = "pageInfo")]
    page_info: PageInfo,
}

#[derive(Deserialize)]
struct PageInfo {
    #[serde(rename = "hasNextPage")]
    has_next_page: bool,
    #[serde(rename = "endCursor")]
    end_cursor: Option<String>,
}

#[derive(Deserialize)]
struct Node {
    identifier: String,
    title: String,
    description: Option<String>,
    url: Option<String>,
    #[serde(rename = "updatedAt")]
    updated_at: String,
    trashed: Option<bool>,
    creator: Option<Person>,
    team: Option<Team>,
}

#[derive(Deserialize)]
struct Person {
    email: Option<String>,
}

#[derive(Deserialize)]
struct Team {
    key: String,
}

fn rfc3339(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn parse_time(text: &str) -> Result<DateTime<Utc>, ConnectorError> {
    DateTime::parse_from_rfc3339(text)
        .map(|t| t.with_timezone(&Utc))
        .map_err(|e| ConnectorError::InvalidResponse(format!("bad timestamp {text:?}: {e}")))
}

fn encode(cursor: &Cursor) -> Result<String, ConnectorError> {
    serde_json::to_string(cursor)
        .map_err(|e| ConnectorError::InvalidResponse(format!("cannot encode cursor: {e}")))
}

#[async_trait::async_trait]
impl Connector for LinearConnector {
    fn name(&self) -> &'static str {
        "linear"
    }

    async fn pull(&self, cursor: Option<&str>) -> Result<Page, ConnectorError> {
        let secret = Some(self.api_key.as_str());
        let cur: Cursor = match cursor {
            None => Cursor::default(),
            Some(c) => serde_json::from_str(c)
                .map_err(|e| ConnectorError::InvalidResponse(format!("bad linear cursor: {e}")))?,
        };
        let body = serde_json::json!({
            "query": query(cur.since.is_some()),
            "variables": { "after": &cur.after, "since": &cur.since },
        });
        let url = http::join(&self.base_url, "/graphql");
        let req = self
            .client
            .post(url)
            .header("Authorization", self.api_key.as_str())
            .json(&body);
        let reply = http::send(req, secret).await?;

        let retry_after = reply
            .headers
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok());
        if reply.status == 429 {
            return Err(ConnectorError::RateLimited {
                retry_after_secs: retry_after,
            });
        }
        let errors = serde_json::from_str::<Envelope>(&reply.body)
            .map(|e| e.errors)
            .unwrap_or_default();
        if let Some(first) = errors.first() {
            if errors.iter().any(GqlError::is_rate_limited) {
                return Err(ConnectorError::RateLimited {
                    retry_after_secs: retry_after,
                });
            }
            return Err(ConnectorError::Status {
                status: reply.status,
                body: http::redact(&first.message, secret),
            });
        }
        if !reply.is_success() {
            return Err(reply.status_error(secret));
        }
        let resp: Response = serde_json::from_str(&reply.body).map_err(|e| {
            ConnectorError::InvalidResponse(http::redact(
                &format!("body is not a GraphQL response: {e}"),
                secret,
            ))
        })?;
        let conn = resp
            .data
            .ok_or_else(|| ConnectorError::InvalidResponse("response has no data".to_owned()))?
            .issues;

        let mut max = cur.max.as_deref().map(parse_time).transpose()?;
        let mut items = Vec::with_capacity(conn.nodes.len());
        for n in conn.nodes {
            let updated_at = parse_time(&n.updated_at)?;
            max = Some(max.map_or(updated_at, |m| m.max(updated_at)));
            let text = match n.description.as_deref() {
                Some(d) if !d.trim().is_empty() => format!("{}\n\n{}", n.title, d),
                _ => n.title.clone(),
            };
            if text.trim().is_empty() {
                continue;
            }
            items.push(ExternalItem {
                external_id: n.identifier,
                kind: SourceKind::Issue,
                title: Some(n.title),
                uri: n.url,
                text,
                language: "und".to_owned(),
                author_email: n.creator.and_then(|p| p.email),
                updated_at,
                container: n.team.map(|t| t.key),
                restricted: self.restricted,
                deleted: n.trashed == Some(true),
            });
        }
        // Linear returns newest first; the page is handed over oldest first.
        items.sort_by_key(|i| i.updated_at);

        let max_text = max.map(rfc3339);
        if conn.page_info.has_next_page {
            let after = conn.page_info.end_cursor.ok_or_else(|| {
                ConnectorError::InvalidResponse("hasNextPage without endCursor".to_owned())
            })?;
            let next = Cursor {
                since: cur.since,
                after: Some(after),
                max: max_text,
            };
            return Ok(Page {
                items,
                next_cursor: Some(encode(&next)?),
                done: false,
            });
        }
        // The pass is complete: the newest timestamp seen becomes the watermark.
        let next = Cursor {
            since: max_text.or(cur.since),
            after: None,
            max: None,
        };
        Ok(Page {
            items,
            next_cursor: Some(encode(&next)?),
            done: true,
        })
    }
}
