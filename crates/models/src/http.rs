//! Shared HTTP helpers. The client honours the standard proxy environment variables
//! (including `NO_PROXY`), which is reqwest's default behaviour.

use crate::ModelError;
use serde_json::Value;

pub(crate) fn client() -> reqwest::Client {
    reqwest::Client::builder().build().unwrap_or_default()
}

pub(crate) fn join(base: &str, path: &str) -> String {
    format!("{}{}", base.trim_end_matches('/'), path)
}

fn redact(text: &str, secret: Option<&str>) -> String {
    match secret {
        Some(s) if !s.is_empty() => text.replace(s, "[redacted]"),
        _ => text.to_string(),
    }
}

/// POST the request and return the parsed JSON body of a 2xx reply.
pub(crate) async fn send(
    req: reqwest::RequestBuilder,
    secret: Option<&str>,
) -> Result<Value, ModelError> {
    let resp = req
        .send()
        .await
        .map_err(|e| ModelError::Http(redact(&e.without_url().to_string(), secret)))?;
    let status = resp.status();
    let body = resp
        .text()
        .await
        .map_err(|e| ModelError::Http(redact(&e.without_url().to_string(), secret)))?;
    if !status.is_success() {
        return Err(ModelError::Status {
            status: status.as_u16(),
            body: redact(&body, secret),
        });
    }
    serde_json::from_str(&body)
        .map_err(|e| ModelError::InvalidResponse(format!("body is not JSON: {e}")))
}
