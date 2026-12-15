//! Daily quotas per tenant (spec 0048), checked against the meter before a model call.
//!
//! `KO_QUOTA_QUESTIONS_PER_DAY` limits questions asked (`Metric::Questions`) and
//! `KO_QUOTA_TOKENS_PER_DAY` the model tokens used (input plus output). A day is the current
//! UTC day. Unset means unlimited. A request over the limit is a 429 with a plain reason and
//! reaches no model. The check runs before the work, so the call that crosses the limit
//! completes; the next one is refused.
//!
//! `KO_QUOTA_STORAGE_BYTES` limits the bytes a tenant keeps in uploaded files (spec 0052). It is
//! a total, not a daily figure, and it counts what is stored now: erasing a file frees its
//! bytes. An upload that would take the total over the limit is refused (429) before it is
//! stored.

use axum::http::StatusCode;
use chrono::{DateTime, Duration, TimeZone, Utc};
use ko_control::Metric;
use serde_json::json;

use crate::ApiExtras;
use crate::ApiState;
use crate::auth::Authed;
use crate::error::ApiError;

/// Per-tenant daily limits. `None` is unlimited.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Quotas {
    pub questions_per_day: Option<u64>,
    pub tokens_per_day: Option<u64>,
    /// Total bytes of uploaded files a tenant may keep.
    pub storage_bytes: Option<u64>,
}

/// What a request is about to spend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Use {
    /// A question to the answer engine: counts against both limits.
    Question,
    /// Any other model call (interview turn, ontology proposal, skill run): tokens only.
    ModelCall,
}

impl Quotas {
    /// Limits from the environment (see the module docs). A value that is not a whole number
    /// is an error, not silently unlimited.
    pub fn from_lookup(get: &dyn Fn(&str) -> Option<String>) -> Result<Self, String> {
        let number = |name: &str| -> Result<Option<u64>, String> {
            match get(name)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
            {
                None => Ok(None),
                Some(v) => v
                    .parse::<u64>()
                    .map(Some)
                    .map_err(|_| format!("{name} must be a whole number")),
            }
        };
        Ok(Self {
            questions_per_day: number("KO_QUOTA_QUESTIONS_PER_DAY")?,
            tokens_per_day: number("KO_QUOTA_TOKENS_PER_DAY")?,
            storage_bytes: number("KO_QUOTA_STORAGE_BYTES")?,
        })
    }

    pub fn is_unlimited(&self) -> bool {
        self.questions_per_day.is_none()
            && self.tokens_per_day.is_none()
            && self.storage_bytes.is_none()
    }
}

/// The current UTC day as `[from, to)`.
fn day_of(now: DateTime<Utc>) -> (DateTime<Utc>, DateTime<Utc>) {
    let from = Utc
        .with_ymd_and_hms(
            chrono::Datelike::year(&now),
            chrono::Datelike::month(&now),
            chrono::Datelike::day(&now),
            0,
            0,
            0,
        )
        .single()
        .unwrap_or(now);
    (from, from + Duration::days(1))
}

fn over(what: &str, limit: u64) -> ApiError {
    ApiError::new(
        StatusCode::TOO_MANY_REQUESTS,
        "quota_exceeded",
        format!("this workspace has reached its daily limit of {limit} {what}; try again tomorrow"),
    )
    .with_details(json!({ "limit": limit, "resource": what }))
}

/// Refuses the request when the caller's tenant is at or over a limit that applies to `use_`.
pub(crate) async fn enforce(
    state: &ApiState,
    extras: &ApiExtras,
    auth: &Authed,
    use_: Use,
) -> Result<(), ApiError> {
    let quotas = extras.quotas;
    if quotas.is_unlimited() {
        return Ok(());
    }
    let (from, to) = day_of(Utc::now());
    let totals = state
        .runtime
        .meter()
        .totals(auth.rt.tenant.id, from, to)
        .await;
    let get = |m: Metric| totals.get(&m).copied().unwrap_or(0);
    if use_ == Use::Question
        && let Some(limit) = quotas.questions_per_day
        && get(Metric::Questions) >= limit
    {
        return Err(over("questions", limit));
    }
    if let Some(limit) = quotas.tokens_per_day
        && get(Metric::InputTokens).saturating_add(get(Metric::OutputTokens)) >= limit
    {
        return Err(over("model tokens", limit));
    }
    Ok(())
}

/// Refuses an upload of `incoming` bytes when the tenant's stored files plus it would pass the
/// storage limit. `stored` is what the tenant keeps now, its unfinished uploads included (spec
/// 0216). The words are plain; the numbers are in the details.
pub(crate) fn enforce_storage(
    extras: &ApiExtras,
    stored: u64,
    incoming: u64,
) -> Result<(), ApiError> {
    match extras.quotas.storage_bytes {
        Some(limit) if stored.saturating_add(incoming) > limit => Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "quota_exceeded",
            "Your workspace is out of storage space for files. Delete some files or ask an admin for more space.",
        )
        .with_details(json!({ "limit": limit, "resource": "storage bytes", "stored": stored }))),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_parse_and_reject_garbage() {
        let get = |name: &str| match name {
            "KO_QUOTA_QUESTIONS_PER_DAY" => Some(" 25 ".to_owned()),
            _ => None,
        };
        let q = Quotas::from_lookup(&get).unwrap_or_default();
        assert_eq!(q.questions_per_day, Some(25));
        assert_eq!(q.tokens_per_day, None);
        assert_eq!(q.storage_bytes, None);
        let bad = |_: &str| Some("lots".to_owned());
        assert!(Quotas::from_lookup(&bad).is_err());
        assert!(Quotas::default().is_unlimited());
    }

    #[test]
    fn a_day_is_midnight_to_midnight_utc() {
        let now = DateTime::parse_from_rfc3339("2026-12-03T15:30:00Z")
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_default();
        let (from, to) = day_of(now);
        assert_eq!(from.to_rfc3339(), "2026-12-03T00:00:00+00:00");
        assert_eq!(to.to_rfc3339(), "2026-12-04T00:00:00+00:00");
    }
}
