//! Slack channel messages via `conversations.history`.
//!
//! Unverified against the real service: the request and response shapes follow the public
//! Slack Web API documentation and have not been run with a real token (spec 0022).

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Mutex, PoisonError};

use chrono::{DateTime, Utc};
use ko_kernel::SourceKind;
use serde::{Deserialize, Serialize};

use crate::http::{self, Reply};
use crate::item::{Connector, ConnectorError, ExternalItem, Page};

const DEFAULT_BASE: &str = "https://slack.com/api";
const PAGE_LIMIT: u32 = 200;

/// A channel to pull, in configuration order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlackChannel {
    pub id: String,
    pub name: String,
    pub private: bool,
}

/// Pulls messages of the configured channels, one page per `pull`.
pub struct SlackConnector {
    token: String,
    channels: Vec<SlackChannel>,
    base_url: String,
    client: reqwest::Client,
    /// Author email per Slack user id. A failed lookup is cached as `None`, so each user is
    /// looked up at most once per connector instance.
    emails: Mutex<BTreeMap<String, Option<String>>>,
}

impl fmt::Debug for SlackConnector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SlackConnector")
            .field("token", &"[redacted]")
            .field("channels", &self.channels)
            .field("base_url", &self.base_url)
            .finish()
    }
}

impl SlackConnector {
    pub fn new(token: impl Into<String>, channels: Vec<SlackChannel>) -> Self {
        Self {
            token: token.into(),
            channels,
            base_url: DEFAULT_BASE.to_owned(),
            client: http::client(),
            emails: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn with_base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = url.into();
        self
    }

    async fn history(
        &self,
        channel: &str,
        oldest: Option<&str>,
        page: Option<&str>,
    ) -> Result<History, ConnectorError> {
        let secret = Some(self.token.as_str());
        let mut query: Vec<(&str, String)> = vec![
            ("channel", channel.to_owned()),
            ("limit", PAGE_LIMIT.to_string()),
            ("inclusive", "false".to_owned()),
        ];
        if let Some(o) = oldest {
            query.push(("oldest", o.to_owned()));
        }
        if let Some(c) = page {
            query.push(("cursor", c.to_owned()));
        }
        let req = self
            .client
            .get(http::join(&self.base_url, "/conversations.history"))
            .query(&query)
            .bearer_auth(&self.token);
        let reply = http::send(req, secret).await?;
        let body = api_body(&reply, secret)?;
        serde_json::from_value(body).map_err(|e| {
            ConnectorError::InvalidResponse(http::redact(
                &format!("body is not a message history: {e}"),
                secret,
            ))
        })
    }

    async fn email_for(&self, user: &str) -> Option<String> {
        let cached = self
            .emails
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(user)
            .cloned();
        if let Some(found) = cached {
            return found;
        }
        let found = self.lookup_email(user).await;
        self.emails
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(user.to_owned(), found.clone());
        found
    }

    /// `None` on any failure: a missing email must not fail the page.
    async fn lookup_email(&self, user: &str) -> Option<String> {
        let secret = Some(self.token.as_str());
        let req = self
            .client
            .get(http::join(&self.base_url, "/users.info"))
            .query(&[("user", user)])
            .bearer_auth(&self.token);
        let reply = http::send(req, secret).await.ok()?;
        let body = api_body(&reply, secret).ok()?;
        body.pointer("/user/profile/email")
            .and_then(serde_json::Value::as_str)
            .filter(|e| !e.trim().is_empty())
            .map(str::to_owned)
    }
}

/// Pull cursor, stored as JSON.
#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    /// Index into the configured channels of the channel being pulled.
    channel: usize,
    /// Per channel id: the newest `ts` already synced. Messages at or before it are skipped.
    oldest: BTreeMap<String, String>,
    /// Slack's cursor for the next (older) page of the current channel.
    page: Option<String>,
    /// Newest `ts` seen so far in the current pass over the current channel. Slack pages
    /// newest first, so the watermark can only move once the pass has read every page.
    #[serde(default)]
    newest: Option<String>,
}

#[derive(Deserialize)]
struct History {
    messages: Vec<Message>,
    #[serde(default)]
    has_more: bool,
    response_metadata: Option<Meta>,
}

#[derive(Deserialize)]
struct Meta {
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
struct Message {
    ts: String,
    subtype: Option<String>,
    text: Option<String>,
    user: Option<String>,
}

#[async_trait::async_trait]
impl Connector for SlackConnector {
    fn name(&self) -> &'static str {
        "slack"
    }

    async fn pull(&self, cursor: Option<&str>) -> Result<Page, ConnectorError> {
        if self.channels.is_empty() {
            return Ok(Page {
                items: Vec::new(),
                next_cursor: None,
                done: true,
            });
        }
        let mut state = match cursor {
            None => State::default(),
            Some(c) => serde_json::from_str::<State>(c).map_err(|e| {
                ConnectorError::InvalidResponse(format!("bad slack cursor: {e}"))
            })?,
        };
        if state.channel >= self.channels.len() {
            // The previous pass over every channel finished: start the next one.
            state.channel = 0;
            state.page = None;
            state.newest = None;
        }
        let channel = &self.channels[state.channel];
        let oldest = state.oldest.get(&channel.id).cloned();
        let history = self
            .history(&channel.id, oldest.as_deref(), state.page.as_deref())
            .await?;

        let mut newest = state.newest.clone();
        let mut items = Vec::new();
        // Slack lists newest first; `items` is reversed to oldest first below.
        for m in &history.messages {
            let is_newer = match &newest {
                Some(n) => ts_key(&m.ts)? > ts_key(n)?,
                None => true,
            };
            if is_newer {
                newest = Some(m.ts.clone());
            }
            let kept_subtype = matches!(m.subtype.as_deref(), None | Some("thread_broadcast"));
            let text = m.text.as_deref().unwrap_or("");
            if !kept_subtype || text.trim().is_empty() {
                continue;
            }
            let author_email = match &m.user {
                Some(user) => self.email_for(user).await,
                None => None,
            };
            items.push(ExternalItem {
                external_id: format!("{}:{}", channel.id, m.ts),
                kind: SourceKind::Message,
                title: Some(format!("#{}", channel.name)),
                uri: None,
                text: text.to_owned(),
                language: "und".to_owned(),
                author_email,
                updated_at: ts_time(&m.ts)?,
                container: Some(channel.name.clone()),
                restricted: channel.private,
                deleted: false,
            });
        }
        items.reverse();

        if history.has_more {
            let next = history
                .response_metadata
                .and_then(|m| m.next_cursor)
                .filter(|c| !c.is_empty())
                .ok_or_else(|| {
                    ConnectorError::InvalidResponse(
                        "has_more without response_metadata.next_cursor".to_owned(),
                    )
                })?;
            state.page = Some(next);
            state.newest = newest;
            return Ok(Page {
                items,
                next_cursor: Some(encode(&state)?),
                done: false,
            });
        }

        // The channel is fully read: its watermark moves to the newest message of the pass.
        if let Some(n) = newest {
            state.oldest.insert(channel.id.clone(), n);
        }
        state.channel += 1;
        state.page = None;
        state.newest = None;
        let done = state.channel >= self.channels.len();
        Ok(Page {
            items,
            next_cursor: Some(encode(&state)?),
            done,
        })
    }
}

fn encode(state: &State) -> Result<String, ConnectorError> {
    serde_json::to_string(state)
        .map_err(|e| ConnectorError::InvalidResponse(format!("cannot encode cursor: {e}")))
}

/// Slack's Web API returns HTTP 200 with `"ok": false` for most errors. Returns the body when
/// `ok` is true.
fn api_body(reply: &Reply, secret: Option<&str>) -> Result<serde_json::Value, ConnectorError> {
    if !reply.is_success() {
        return Err(reply.rate_limited().unwrap_or_else(|| {
            if reply.status == 429 {
                ConnectorError::RateLimited {
                    retry_after_secs: retry_after(reply),
                }
            } else {
                reply.status_error(secret)
            }
        }));
    }
    let body: serde_json::Value = serde_json::from_str(&reply.body).map_err(|e| {
        ConnectorError::InvalidResponse(http::redact(
            &format!("body is not JSON: {e}"),
            secret,
        ))
    })?;
    if body.get("ok").and_then(serde_json::Value::as_bool) == Some(true) {
        return Ok(body);
    }
    let error = body
        .get("error")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown_error");
    if error == "ratelimited" {
        return Err(ConnectorError::RateLimited {
            retry_after_secs: retry_after(reply),
        });
    }
    Err(ConnectorError::Status {
        status: 200,
        body: http::redact(error, secret),
    })
}

fn retry_after(reply: &Reply) -> Option<u64> {
    reply
        .headers
        .get("retry-after")?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// Orders Slack timestamps (`"<seconds>.<six digit fraction>"`) without floating point.
fn ts_key(ts: &str) -> Result<(u64, u64), ConnectorError> {
    let bad = || ConnectorError::InvalidResponse(format!("bad slack ts {ts:?}"));
    let (secs, frac) = ts.split_once('.').unwrap_or((ts, ""));
    let secs: u64 = secs.parse().map_err(|_| bad())?;
    let micros: String = format!("{frac:0<6}").chars().take(6).collect();
    let micros: u64 = micros.parse().map_err(|_| bad())?;
    Ok((secs, micros))
}

fn ts_time(ts: &str) -> Result<DateTime<Utc>, ConnectorError> {
    let (secs, _) = ts_key(ts)?;
    i64::try_from(secs)
        .ok()
        .and_then(|s| DateTime::from_timestamp(s, 0))
        .ok_or_else(|| ConnectorError::InvalidResponse(format!("slack ts out of range {ts:?}")))
}
