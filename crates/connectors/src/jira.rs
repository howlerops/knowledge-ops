//! Jira issues via the Jira Cloud REST API v3 (`/rest/api/3/search/jql`).
//!
//! Unverified against the real service: written from the API documentation and tested only
//! against an in-process mock. Run it once with a real site and API token before relying on it.
//!
//! JQL dates are written in UTC. Jira reads a JQL date in the authenticated user's own time
//! zone, so a user whose Jira time zone is behind UTC can make a pass skip issues updated in
//! the gap. Keep the Jira user's time zone at UTC until this is verified.

use std::fmt;

use chrono::{DateTime, SecondsFormat, Utc};
use ko_kernel::SourceKind;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::http;
use crate::item::{Connector, ConnectorError, ExternalItem, Page};

const PAGE_SIZE: usize = 50;
const FIELDS: &str = "summary,description,updated,reporter,project";
/// `2024-05-01T10:20:30.000+0000`, as Jira writes `updated`.
const UPDATED_FORMAT: &str = "%Y-%m-%dT%H:%M:%S%.f%z";
/// The minute-precision date form accepted in JQL.
const JQL_FORMAT: &str = "%Y-%m-%d %H:%M";
const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Pulls issues of one Jira site, optionally limited to one project.
pub struct JiraConnector {
    base_url: String,
    email: String,
    api_token: String,
    project: Option<String>,
    restricted: bool,
    client: reqwest::Client,
}

impl fmt::Debug for JiraConnector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JiraConnector")
            .field("base_url", &self.base_url)
            .field("email", &"[redacted]")
            .field("api_token", &"[redacted]")
            .field("project", &self.project)
            .field("restricted", &self.restricted)
            .finish()
    }
}

impl JiraConnector {
    /// `base_url` is the site, e.g. `https://example.atlassian.net`.
    pub fn new(
        base_url: impl Into<String>,
        email: impl Into<String>,
        api_token: impl Into<String>,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            email: email.into(),
            api_token: api_token.into(),
            project: None,
            restricted: false,
            client: http::client(),
        }
    }

    /// Only pulls issues of the project with this key.
    pub fn project(mut self, key: impl Into<String>) -> Self {
        self.project = Some(key.into());
        self
    }

    /// Marks every item restricted.
    pub fn restricted(mut self, yes: bool) -> Self {
        self.restricted = yes;
        self
    }

    /// The `Authorization` header value: `Basic base64(email:token)`.
    fn auth_header(&self) -> String {
        format!("Basic {}", base64_encode(self.credentials().as_bytes()))
    }

    /// The `email:token` pair as sent in Basic auth.
    fn credentials(&self) -> String {
        format!("{}:{}", self.email, self.api_token)
    }

    /// Redacts the `email:token` pair, its base64 form and the bare token from `text`.
    fn redact(&self, text: &str) -> String {
        let pair = self.credentials();
        let encoded = base64_encode(pair.as_bytes());
        let text = http::redact(text, Some(&pair));
        let text = http::redact(&text, Some(&encoded));
        http::redact(&text, Some(&self.api_token))
    }

    fn redact_error(&self, err: ConnectorError) -> ConnectorError {
        match err {
            ConnectorError::Http(s) => ConnectorError::Http(self.redact(&s)),
            other => other,
        }
    }

    fn failure(&self, reply: &http::Reply) -> ConnectorError {
        if reply.status == 429 {
            return ConnectorError::RateLimited {
                retry_after_secs: reply
                    .headers
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.trim().parse().ok()),
            };
        }
        if let Some(e) = reply.rate_limited() {
            return e;
        }
        ConnectorError::Status {
            status: reply.status,
            body: self.redact(&reply.body),
        }
    }

    fn jql(&self, since: Option<DateTime<Utc>>) -> String {
        let mut filters = Vec::new();
        if let Some(key) = &self.project {
            filters.push(format!("project = {}", quote(key)));
        }
        if let Some(since) = since {
            filters.push(format!(
                "updated >= {}",
                quote(&since.format(JQL_FORMAT).to_string())
            ));
        }
        let mut jql = filters.join(" AND ");
        if !jql.is_empty() {
            jql.push(' ');
        }
        jql.push_str("ORDER BY updated ASC");
        jql
    }
}

/// Pagination state carried in the cursor string.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Cursor {
    since: Option<String>,
    page: Option<String>,
    max: Option<String>,
}

#[derive(Deserialize)]
struct SearchReply {
    issues: Vec<Issue>,
    #[serde(rename = "nextPageToken", default)]
    next_page_token: Option<String>,
    #[serde(rename = "isLast", default)]
    is_last: bool,
}

#[derive(Deserialize)]
struct Issue {
    key: String,
    fields: Fields,
}

#[derive(Deserialize)]
struct Fields {
    summary: Option<String>,
    description: Option<Value>,
    updated: String,
    reporter: Option<User>,
    project: Option<Project>,
}

#[derive(Deserialize)]
struct User {
    #[serde(rename = "emailAddress")]
    email_address: Option<String>,
}

#[derive(Deserialize)]
struct Project {
    key: String,
}

fn quote(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

fn rfc3339(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn parse_rfc3339(text: &str) -> Result<DateTime<Utc>, ConnectorError> {
    DateTime::parse_from_rfc3339(text)
        .map(|t| t.with_timezone(&Utc))
        .map_err(|e| ConnectorError::InvalidResponse(format!("bad cursor time {text:?}: {e}")))
}

fn parse_updated(text: &str) -> Result<DateTime<Utc>, ConnectorError> {
    DateTime::parse_from_str(text, UPDATED_FORMAT)
        .or_else(|_| DateTime::parse_from_rfc3339(text))
        .map(|t| t.with_timezone(&Utc))
        .map_err(|e| ConnectorError::InvalidResponse(format!("bad updated {text:?}: {e}")))
}

/// Flattens an Atlassian Document Format node, or a plain string, to text. A newline ends
/// each paragraph, heading and list item.
fn flatten_adf(node: &Value, out: &mut String) {
    match node {
        Value::String(s) => out.push_str(s),
        Value::Array(items) => {
            for item in items {
                flatten_adf(item, out);
            }
        }
        Value::Object(map) => {
            if let Some(text) = map.get("text").and_then(Value::as_str) {
                out.push_str(text);
            }
            if let Some(children) = map.get("content") {
                flatten_adf(children, out);
            }
            let block = matches!(
                map.get("type").and_then(Value::as_str),
                Some("paragraph" | "heading" | "listItem")
            );
            if block && !out.ends_with('\n') {
                out.push('\n');
            }
        }
        _ => {}
    }
}

fn description_text(description: Option<&Value>) -> String {
    let mut out = String::new();
    if let Some(node) = description {
        flatten_adf(node, &mut out);
    }
    out.trim().to_owned()
}

/// Standard base64 with padding.
fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk.first().copied().unwrap_or(0);
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        let n = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        let symbol = |shift: u32| {
            let index = ((n >> shift) & 63) as usize;
            char::from(BASE64_ALPHABET.get(index).copied().unwrap_or(b'='))
        };
        out.push(symbol(18));
        out.push(symbol(12));
        out.push(if chunk.len() > 1 { symbol(6) } else { '=' });
        out.push(if chunk.len() > 2 { symbol(0) } else { '=' });
    }
    out
}

#[async_trait::async_trait]
impl Connector for JiraConnector {
    fn name(&self) -> &'static str {
        "jira"
    }

    async fn pull(&self, cursor: Option<&str>) -> Result<Page, ConnectorError> {
        let state: Cursor = match cursor {
            None => Cursor::default(),
            Some(c) => serde_json::from_str(c)
                .map_err(|e| ConnectorError::InvalidResponse(format!("bad jira cursor: {e}")))?,
        };
        let since = state.since.as_deref().map(parse_rfc3339).transpose()?;
        let mut max = state.max.as_deref().map(parse_rfc3339).transpose()?;

        let mut query: Vec<(&str, String)> = vec![
            ("jql", self.jql(since)),
            ("maxResults", PAGE_SIZE.to_string()),
            ("fields", FIELDS.to_owned()),
        ];
        if let Some(page) = &state.page {
            query.push(("nextPageToken", page.clone()));
        }
        let url = http::join(&self.base_url, "/rest/api/3/search/jql");
        let req = self
            .client
            .get(url)
            .query(&query)
            .header("Authorization", self.auth_header())
            .header("Accept", "application/json");
        let reply = http::send(req, Some(self.api_token.as_str()))
            .await
            .map_err(|e| self.redact_error(e))?;
        if !reply.is_success() {
            return Err(self.failure(&reply));
        }
        let parsed: SearchReply = serde_json::from_str(&reply.body).map_err(|e| {
            ConnectorError::InvalidResponse(
                self.redact(&format!("body is not a jira search result: {e}")),
            )
        })?;

        let mut items = Vec::with_capacity(parsed.issues.len());
        for issue in parsed.issues {
            let updated_at = parse_updated(&issue.fields.updated)?;
            max = Some(max.map_or(updated_at, |m| m.max(updated_at)));

            let summary = issue.fields.summary.unwrap_or_default().trim().to_owned();
            let description = description_text(issue.fields.description.as_ref());
            let text = [summary.as_str(), description.as_str()]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");
            if text.is_empty() {
                continue;
            }
            let uri = http::join(&self.base_url, &format!("/browse/{}", issue.key));
            items.push(ExternalItem {
                external_id: issue.key,
                kind: SourceKind::Issue,
                title: (!summary.is_empty()).then(|| summary.clone()),
                uri: Some(uri),
                text,
                language: "und".to_owned(),
                author_email: issue
                    .fields
                    .reporter
                    .and_then(|r| r.email_address)
                    .filter(|e| !e.is_empty()),
                updated_at,
                container: issue.fields.project.map(|p| p.key),
                restricted: self.restricted,
                deleted: false,
            });
        }
        items.sort_by_key(|i| i.updated_at);

        let done = parsed.is_last || parsed.next_page_token.as_deref().is_none_or(str::is_empty);
        let next = if done {
            let since = max.or(since);
            Cursor {
                since: since.map(rfc3339),
                page: None,
                max: None,
            }
        } else {
            Cursor {
                since: since.map(rfc3339),
                page: parsed.next_page_token,
                max: max.map(rfc3339),
            }
        };
        let next_cursor = serde_json::to_string(&next).map_err(|e| {
            ConnectorError::InvalidResponse(format!("cannot encode jira cursor: {e}"))
        })?;
        Ok(Page {
            items,
            next_cursor: Some(next_cursor),
            done,
        })
    }
}
