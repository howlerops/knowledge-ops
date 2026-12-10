//! `PgMeter`: usage events in an append-only table.

use std::collections::BTreeMap;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ko_control::{Meter, Metric, UsageEvent};
use ko_kernel::TenantId;
use sqlx::{PgPool, Row};

use crate::PgError;

/// Postgres-backed meter. Cheap to clone (it shares the pool).
///
/// `Meter::record` cannot fail, so a failed write is logged at error level and dropped; use
/// [`PgMeter::try_record`] where the caller can act on the failure. Quantities above
/// `i64::MAX` are stored as `i64::MAX`, and totals saturate there.
#[derive(Debug, Clone)]
pub struct PgMeter {
    pool: PgPool,
}

fn metric_name(metric: Metric) -> Result<String, PgError> {
    match serde_json::to_value(metric)? {
        serde_json::Value::String(s) => Ok(s),
        other => Err(PgError::Corrupt(format!("metric encodes as {other}"))),
    }
}

fn parse_metric(name: &str) -> Option<Metric> {
    serde_json::from_value(serde_json::Value::String(name.to_owned())).ok()
}

impl PgMeter {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Appends one event.
    pub async fn try_record(&self, event: UsageEvent) -> Result<(), PgError> {
        let quantity = i64::try_from(event.quantity).unwrap_or(i64::MAX);
        sqlx::query(
            "INSERT INTO usage_events (tenant_id, metric, quantity, at) VALUES ($1, $2, $3, $4)",
        )
        .bind(event.tenant.as_uuid())
        .bind(metric_name(event.metric)?)
        .bind(quantity)
        .bind(event.at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Total per metric for a tenant in `[from, to)`.
    pub async fn try_totals(
        &self,
        tenant: TenantId,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<BTreeMap<Metric, u64>, PgError> {
        let rows = sqlx::query(
            "SELECT metric, LEAST(SUM(quantity), 9223372036854775807)::bigint AS total
             FROM usage_events
             WHERE tenant_id = $1 AND at >= $2 AND at < $3
             GROUP BY metric",
        )
        .bind(tenant.as_uuid())
        .bind(from)
        .bind(to)
        .fetch_all(&self.pool)
        .await?;
        let mut out = BTreeMap::new();
        for row in rows {
            let name: String = row.try_get("metric")?;
            let total: i64 = row.try_get("total")?;
            match parse_metric(&name) {
                Some(metric) => {
                    out.insert(metric, u64::try_from(total).unwrap_or(0));
                }
                None => tracing::warn!(metric = %name, "ignoring usage rows of an unknown metric"),
            }
        }
        Ok(out)
    }
}

#[async_trait]
impl Meter for PgMeter {
    async fn record(&self, event: UsageEvent) {
        if let Err(e) = self.try_record(event).await {
            tracing::error!(error = %e, "usage event lost: database write failed");
        }
    }

    async fn totals(
        &self,
        tenant: TenantId,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> BTreeMap<Metric, u64> {
        match self.try_totals(tenant, from, to).await {
            Ok(t) => t,
            Err(e) => {
                tracing::error!(error = %e, "usage totals unavailable: database read failed");
                BTreeMap::new()
            }
        }
    }
}
