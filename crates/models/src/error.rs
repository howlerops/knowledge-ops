use crate::Purpose;

/// Errors from model providers. Messages never contain API keys.
#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("http error: {0}")]
    Http(String),
    #[error("provider returned status {status}: {body}")]
    Status { status: u16, body: String },
    #[error("invalid response: {0}")]
    InvalidResponse(String),
    #[error("schema violation: {0}")]
    SchemaViolation(String),
    #[error("no fixture: {0}")]
    NoFixture(String),
    #[error("not permitted: {0}")]
    NotPermitted(String),
    /// The reply was cut off by the output limit; the same request would truncate again.
    #[error("reply to the {purpose:?} request was cut off at the {max_tokens}-token output limit")]
    Truncated { purpose: Purpose, max_tokens: u32 },
    #[error("scripted error: {0}")]
    Scripted(String),
}

/// Marks the end of a `Status` body that carries the provider's `Retry-After`. `ModelError::Status`
/// has no field for it (a new field would break every `Status { status, body }` literal and pattern
/// in other crates), so the HTTP clients append this line to the body and `retry_after` reads it.
const RETRY_AFTER_MARKER: &str = "\n[retry-after-ms: ";

impl ModelError {
    /// A `Status` error that also carries the provider's `Retry-After`, when it sent one.
    pub fn status_with_retry_after(
        status: u16,
        body: String,
        retry_after: Option<std::time::Duration>,
    ) -> Self {
        let body = match retry_after {
            Some(d) => format!("{body}{RETRY_AFTER_MARKER}{}]", d.as_millis()),
            None => body,
        };
        Self::Status { status, body }
    }

    /// The `Retry-After` the provider sent with a `Status` error, if any.
    pub fn retry_after(&self) -> Option<std::time::Duration> {
        let Self::Status { body, .. } = self else {
            return None;
        };
        let at = body.rfind(RETRY_AFTER_MARKER)?;
        let digits = body[at + RETRY_AFTER_MARKER.len()..].strip_suffix(']')?;
        digits
            .parse::<u64>()
            .ok()
            .map(std::time::Duration::from_millis)
    }
}

/// Parses a `Retry-After` header value given in seconds (`"7"`, `"1.5"`). The HTTP-date form is
/// not understood and reads as absent.
pub(crate) fn parse_retry_after(value: &str) -> Option<std::time::Duration> {
    let secs: f64 = value.trim().parse().ok()?;
    if !secs.is_finite() || secs < 0.0 {
        return None;
    }
    std::time::Duration::try_from_secs_f64(secs.min(86_400.0)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn retry_after_round_trips_through_the_body() {
        let e = ModelError::status_with_retry_after(
            429,
            "slow down".into(),
            Some(Duration::from_millis(1500)),
        );
        assert_eq!(e.retry_after(), Some(Duration::from_millis(1500)));
        let plain = ModelError::status_with_retry_after(429, "slow down".into(), None);
        assert_eq!(plain.retry_after(), None);
        assert!(matches!(&plain, ModelError::Status { body, .. } if body == "slow down"));
        assert_eq!(ModelError::Http("x".into()).retry_after(), None);
    }

    #[test]
    fn retry_after_header_values() {
        assert_eq!(parse_retry_after("7"), Some(Duration::from_secs(7)));
        assert_eq!(
            parse_retry_after(" 1.5 "),
            Some(Duration::from_millis(1500))
        );
        assert_eq!(parse_retry_after("-1"), None);
        assert_eq!(parse_retry_after("Wed, 21 Oct 2026 07:28:00 GMT"), None);
        assert_eq!(parse_retry_after("NaN"), None);
    }
}
