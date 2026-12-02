//! Shared HTTP helpers for connectors. The client honours the standard proxy environment
//! variables, as in `ko-models`. Secrets are redacted from every error produced here.

use std::time::Duration;

use reqwest::header::HeaderMap;

use crate::item::ConnectorError;

pub(crate) fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap_or_default()
}

pub(crate) fn join(base: &str, path: &str) -> String {
    format!("{}{}", base.trim_end_matches('/'), path)
}

pub(crate) fn redact(text: &str, secret: Option<&str>) -> String {
    match secret {
        Some(s) if !s.is_empty() => text.replace(s, "[redacted]"),
        _ => text.to_owned(),
    }
}

/// A completed HTTP exchange, whatever the status.
pub(crate) struct Reply {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: String,
}

impl Reply {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// `Status` error with the body redacted.
    pub fn status_error(&self, secret: Option<&str>) -> ConnectorError {
        ConnectorError::Status {
            status: self.status,
            body: redact(&self.body, secret),
        }
    }

    /// `Some(RateLimited)` for 403/429 carrying `x-ratelimit-remaining: 0` or `retry-after`.
    pub fn rate_limited(&self) -> Option<ConnectorError> {
        if self.status != 403 && self.status != 429 {
            return None;
        }
        let header = |name: &str| {
            self.headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
        };
        let retry_after = header("retry-after");
        let exhausted = header("x-ratelimit-remaining") == Some("0");
        if retry_after.is_none() && !exhausted {
            return None;
        }
        Some(ConnectorError::RateLimited {
            retry_after_secs: retry_after.and_then(|v| v.parse().ok()),
        })
    }
}

/// Sends the request and returns the reply for any status.
pub(crate) async fn send(
    req: reqwest::RequestBuilder,
    secret: Option<&str>,
) -> Result<Reply, ConnectorError> {
    let resp = req
        .send()
        .await
        .map_err(|e| ConnectorError::Http(redact(&e.without_url().to_string(), secret)))?;
    let status = resp.status().as_u16();
    let headers = resp.headers().clone();
    let body = resp
        .text()
        .await
        .map_err(|e| ConnectorError::Http(redact(&e.without_url().to_string(), secret)))?;
    Ok(Reply {
        status,
        headers,
        body,
    })
}
