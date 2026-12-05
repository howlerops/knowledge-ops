//! GitHub issues and pull requests.

use std::fmt;

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ko_kernel::SourceKind;
use serde::Deserialize;

use crate::http;
use crate::item::{Connector, ConnectorError, ExternalItem, Page};

const PAGE_SIZE: usize = 50;
const DEFAULT_BASE: &str = "https://api.github.com";

/// Pulls issues and pull requests of one repository.
pub struct GitHubConnector {
    token: String,
    repo: String,
    base_url: String,
    private_repo: bool,
    client: reqwest::Client,
}

impl fmt::Debug for GitHubConnector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GitHubConnector")
            .field("token", &"[redacted]")
            .field("repo", &self.repo)
            .field("base_url", &self.base_url)
            .field("private_repo", &self.private_repo)
            .finish()
    }
}

impl GitHubConnector {
    /// `repo` is `"owner/name"`.
    pub fn new(token: impl Into<String>, repo: impl Into<String>) -> Self {
        Self {
            token: token.into(),
            repo: repo.into(),
            base_url: DEFAULT_BASE.to_owned(),
            private_repo: false,
            client: http::client(),
        }
    }

    pub fn with_base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = url.into();
        self
    }

    /// Marks every item restricted.
    pub fn private_repo(mut self, yes: bool) -> Self {
        self.private_repo = yes;
        self
    }
}

#[derive(Deserialize)]
struct Entry {
    number: u64,
    title: String,
    body: Option<String>,
    html_url: Option<String>,
    updated_at: String,
    pull_request: Option<serde_json::Value>,
}

fn rfc3339(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, true)
}

#[async_trait::async_trait]
impl Connector for GitHubConnector {
    fn name(&self) -> &'static str {
        "github"
    }

    async fn pull(&self, cursor: Option<&str>) -> Result<Page, ConnectorError> {
        let secret = Some(self.token.as_str());
        let url = http::join(&self.base_url, &format!("/repos/{}/issues", self.repo));
        let mut query: Vec<(&str, String)> = vec![
            ("state", "all".to_owned()),
            ("sort", "updated".to_owned()),
            ("direction", "asc".to_owned()),
            ("per_page", PAGE_SIZE.to_string()),
        ];
        if let Some(c) = cursor {
            query.push(("since", c.to_owned()));
        }
        let req = self
            .client
            .get(url)
            .query(&query)
            .bearer_auth(&self.token)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .header("User-Agent", "ko-connectors");
        let reply = http::send(req, secret).await?;
        if !reply.is_success() {
            return Err(reply
                .rate_limited()
                .unwrap_or_else(|| reply.status_error(secret)));
        }
        let entries: Vec<Entry> = serde_json::from_str(&reply.body).map_err(|e| {
            ConnectorError::InvalidResponse(http::redact(
                &format!("body is not a list of issues: {e}"),
                secret,
            ))
        })?;
        let full = entries.len() >= PAGE_SIZE;
        let mut items = Vec::with_capacity(entries.len());
        for e in entries {
            let updated_at = DateTime::parse_from_rfc3339(&e.updated_at)
                .map_err(|err| {
                    ConnectorError::InvalidResponse(format!(
                        "bad updated_at {:?}: {err}",
                        e.updated_at
                    ))
                })?
                .with_timezone(&Utc);
            let body = e.body.unwrap_or_default();
            let text = if body.trim().is_empty() {
                e.title.clone()
            } else {
                format!("{}\n\n{}", e.title, body)
            };
            items.push(ExternalItem {
                external_id: format!("{}#{}", self.repo, e.number),
                kind: if e.pull_request.is_some() {
                    SourceKind::PullRequest
                } else {
                    SourceKind::Issue
                },
                title: Some(e.title),
                uri: e.html_url,
                text,
                language: "und".to_owned(),
                author_email: None,
                updated_at,
                container: Some(self.repo.clone()),
                restricted: self.private_repo,
                deleted: false,
            });
        }
        items.sort_by_key(|i| i.updated_at);
        let Some(max) = items.last().map(|i| i.updated_at) else {
            return Ok(Page {
                items,
                next_cursor: None,
                done: true,
            });
        };
        let stuck = full
            && cursor
                .and_then(|c| DateTime::parse_from_rfc3339(c).ok())
                .is_some_and(|c| items.iter().all(|i| i.updated_at == c.with_timezone(&Utc)));
        let next = if stuck {
            max + Duration::seconds(1)
        } else {
            max
        };
        Ok(Page {
            items,
            next_cursor: Some(rfc3339(next)),
            done: !full,
        })
    }
}
