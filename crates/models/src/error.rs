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

/// Like `RETRY_AFTER_MARKER` for a `Retry-After` given as an HTTP date: the date as Unix seconds.
/// It needs the clock of whoever waits, so it is stored as the instant, not as a wait.
const RETRY_AFTER_DATE_MARKER: &str = "\n[retry-after-at: ";

/// A `Retry-After` header value, understood.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RetryAfterHeader {
    /// Seconds to wait.
    Delay(std::time::Duration),
    /// The instant to wait until, as Unix seconds.
    At(u64),
}

impl ModelError {
    /// A `Status` error with the provider's `Retry-After` header, in whichever form it came.
    pub(crate) fn status_with_header(
        status: u16,
        body: String,
        header: Option<RetryAfterHeader>,
    ) -> Self {
        match header {
            Some(RetryAfterHeader::Delay(d)) => {
                Self::status_with_retry_after(status, body, Some(d))
            }
            Some(RetryAfterHeader::At(secs)) => Self::Status {
                status,
                body: format!("{body}{RETRY_AFTER_DATE_MARKER}{secs}]"),
            },
            None => Self::Status { status, body },
        }
    }

    /// Like [`retry_after`](Self::retry_after), and also understands a `Retry-After` given as an
    /// HTTP date: the wait is the time from `now` to it, zero for a date that has passed.
    pub fn retry_after_at(&self, now: std::time::SystemTime) -> Option<std::time::Duration> {
        if let Some(d) = self.retry_after() {
            return Some(d);
        }
        let Self::Status { body, .. } = self else {
            return None;
        };
        let at = body.rfind(RETRY_AFTER_DATE_MARKER)?;
        let digits = body[at + RETRY_AFTER_DATE_MARKER.len()..].strip_suffix(']')?;
        let when = std::time::UNIX_EPOCH + std::time::Duration::from_secs(digits.parse().ok()?);
        Some(when.duration_since(now).unwrap_or_default())
    }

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

/// Parses a `Retry-After` header value in either form: seconds, or an HTTP date (IMF-fixdate,
/// `Wed, 21 Oct 2026 07:28:00 GMT`). Anything else reads as absent.
pub(crate) fn parse_retry_after_header(value: &str) -> Option<RetryAfterHeader> {
    if let Some(d) = parse_retry_after(value) {
        return Some(RetryAfterHeader::Delay(d));
    }
    parse_imf_fixdate(value).map(RetryAfterHeader::At)
}

/// `Sun, 06 Nov 1994 08:49:37 GMT` as Unix seconds. Only the fixed IMF form, only GMT.
fn parse_imf_fixdate(value: &str) -> Option<u64> {
    let mut parts = value.trim().split(' ');
    let weekday = parts.next()?.strip_suffix(',')?;
    if !["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].contains(&weekday) {
        return None;
    }
    let day: i64 = parts.next()?.parse().ok()?;
    let month = parts.next()?;
    let month = 1 + [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|m| *m == month)? as i64;
    let year: i64 = parts.next()?.parse().ok()?;
    let mut clock = parts.next()?.split(':');
    let hour: i64 = clock.next()?.parse().ok()?;
    let minute: i64 = clock.next()?.parse().ok()?;
    let second: i64 = clock.next()?.parse().ok()?;
    if clock.next().is_some() || parts.next()? != "GMT" || parts.next().is_some() {
        return None;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if !(1..=days_in_month).contains(&day)
        || !(1970..=9999).contains(&year)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    // Days since 1970-01-01 (Howard Hinnant's civil-from-days, inverted).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + hour * 3_600 + minute * 60 + second).ok()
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
    fn http_dates_parse_to_unix_seconds() {
        // 2026-10-21 07:28:00 UTC
        assert_eq!(
            parse_imf_fixdate("Wed, 21 Oct 2026 07:28:00 GMT"),
            Some(1_792_567_680)
        );
        assert_eq!(
            parse_imf_fixdate("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(784_111_777)
        );
        assert_eq!(parse_imf_fixdate("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(
            parse_imf_fixdate("Thu, 29 Feb 2024 12:00:00 GMT"),
            Some(1_709_208_000)
        );
        for bad in [
            "",
            "soon",
            "Wed, 31 Apr 2026 07:28:00 GMT",
            "Wed, 21 Oct 2026 24:28:00 GMT",
            "Wed, 21 Oct 2026 07:28:00 PST",
            "Wed, 21 Oct 2026 07:28:00",
            "Wednesday, 21-Oct-26 07:28:00 GMT",
            "21 Oct 2026 07:28:00 GMT",
            "Wed, 21 Foo 2026 07:28:00 GMT",
        ] {
            assert_eq!(parse_imf_fixdate(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_dated_retry_after_is_a_wait_from_now() {
        let at = std::time::UNIX_EPOCH + Duration::from_secs(1_792_567_680);
        let e = ModelError::status_with_header(
            429,
            "slow".into(),
            parse_retry_after_header("Wed, 21 Oct 2026 07:28:00 GMT"),
        );
        assert_eq!(e.retry_after(), None);
        assert_eq!(
            e.retry_after_at(at - Duration::from_secs(30)),
            Some(Duration::from_secs(30))
        );
        assert_eq!(e.retry_after_at(at), Some(Duration::ZERO));
        assert_eq!(
            e.retry_after_at(at + Duration::from_secs(99)),
            Some(Duration::ZERO)
        );
        let nonsense =
            ModelError::status_with_header(429, "x".into(), parse_retry_after_header("soon"));
        assert_eq!(nonsense.retry_after_at(at), None);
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
