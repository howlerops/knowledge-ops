//! Shared HTTP helpers. The client honours the standard proxy environment variables
//! (including `NO_PROXY`), which is reqwest's default behaviour.

use crate::ModelError;
use crate::error::parse_retry_after_header;
use serde_json::Value;

pub(crate) fn client() -> reqwest::Client {
    reqwest::Client::builder().build().unwrap_or_default()
}

pub(crate) fn join(base: &str, path: &str) -> String {
    let base = base.trim_end_matches('/');
    // Some OpenAI-compatible services put their own version in the base URL
    // (for example `.../api/paas/v4`) and expose `/chat/completions` directly under it.
    // When the base already ends in a version segment, do not add `/v1` again.
    let versioned = base.rsplit('/').next().is_some_and(|seg| {
        seg.len() > 1 && seg.starts_with('v') && seg[1..].chars().all(|c| c.is_ascii_digit())
    });
    match path.strip_prefix("/v1") {
        Some(rest) if versioned => format!("{base}{rest}"),
        _ => format!("{base}{path}"),
    }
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
    let retry_after = resp
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_retry_after_header);
    let body = resp
        .text()
        .await
        .map_err(|e| ModelError::Http(redact(&e.without_url().to_string(), secret)))?;
    if !status.is_success() {
        return Err(ModelError::status_with_header(
            status.as_u16(),
            redact(&body, secret),
            retry_after,
        ));
    }
    serde_json::from_str(&body)
        .map_err(|e| ModelError::InvalidResponse(format!("body is not JSON: {e}")))
}

#[cfg(test)]
mod tests {
    use super::join;

    #[test]
    fn join_adds_v1_unless_the_base_is_already_versioned() {
        assert_eq!(
            join("https://api.openai.com", "/v1/chat/completions"),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            join("http://localhost:8000/", "/v1/embeddings"),
            "http://localhost:8000/v1/embeddings"
        );
        assert_eq!(
            join(
                "https://api.z.ai/api/coding/paas/v4",
                "/v1/chat/completions"
            ),
            "https://api.z.ai/api/coding/paas/v4/chat/completions"
        );
        assert_eq!(
            join("https://host/v1", "/v1/chat/completions"),
            "https://host/v1/chat/completions"
        );
        assert_eq!(
            join("https://host/vault", "/v1/chat/completions"),
            "https://host/vault/v1/chat/completions"
        );
        assert_eq!(
            join("https://api.anthropic.com", "/v1/messages"),
            "https://api.anthropic.com/v1/messages"
        );
    }
}
