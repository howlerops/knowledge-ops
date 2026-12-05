#![allow(clippy::unwrap_used)]

mod common;
use common::TestDb;

use std::sync::Arc;

use chrono::{Duration, TimeZone, Utc};
use ko_control::{MemoryMeter, Meter, MeteredChat, Metric, UsageEvent};
use ko_control_pg::PgMeter;
use ko_kernel::TenantId;
use ko_models::{ChatModel, ChatRequest, ChatResponse, MockChat, Purpose, Usage};

/// The in-memory meter's behavioural test (crates/control/tests/meter.rs), against any meter.
async fn interval_and_isolation(meter: &dyn Meter) {
    let a = TenantId::new();
    let b = TenantId::new();
    let t0 = Utc.with_ymd_and_hms(2026, 3, 1, 0, 0, 0).unwrap();
    let t1 = t0 + Duration::days(1);
    let t2 = t0 + Duration::days(2);
    let event = |tenant, metric, quantity, at| UsageEvent {
        tenant,
        metric,
        quantity,
        at,
    };
    meter.record(event(a, Metric::Questions, 2, t0)).await;
    meter.record(event(a, Metric::Questions, 3, t1)).await;
    meter
        .record(event(a, Metric::Questions, 5, t1 - Duration::seconds(1)))
        .await;
    meter.record(event(a, Metric::SkillRuns, 1, t0)).await;
    meter.record(event(b, Metric::Questions, 100, t0)).await;
    meter.record(event(a, Metric::Questions, 1000, t2)).await;

    // [t0, t1): includes t0, excludes t1.
    let totals = meter.totals(a, t0, t1).await;
    assert_eq!(totals.get(&Metric::Questions), Some(&7));
    assert_eq!(totals.get(&Metric::SkillRuns), Some(&1));
    assert_eq!(totals.len(), 2);

    // Tenant b sees only its own events.
    let totals_b = meter.totals(b, t0, t2).await;
    assert_eq!(totals_b.get(&Metric::Questions), Some(&100));
    assert_eq!(totals_b.len(), 1);

    assert!(meter.totals(a, t2, t2).await.is_empty());
    assert!(meter.totals(TenantId::new(), t0, t2).await.is_empty());
}

#[tokio::test]
async fn memory_and_pg_meters_agree() {
    interval_and_isolation(&MemoryMeter::new()).await;
    let Some(db) = TestDb::migrated("memory_and_pg_meters_agree").await else {
        return;
    };
    interval_and_isolation(&PgMeter::new(db.pool.clone())).await;
    db.cleanup().await;
}

#[tokio::test]
async fn every_metric_round_trips_and_totals_survive_reconnect() {
    let Some(db) = TestDb::migrated("every_metric_round_trips_and_totals_survive_reconnect").await
    else {
        return;
    };
    let meter = PgMeter::new(db.pool.clone());
    let tenant = TenantId::new();
    let at = Utc.with_ymd_and_hms(2026, 5, 5, 5, 5, 5).unwrap();
    let metrics = [
        Metric::InterviewTurns,
        Metric::SourcesIngested,
        Metric::InputTokens,
        Metric::OutputTokens,
        Metric::Questions,
        Metric::SkillRuns,
        Metric::StorageBytes,
    ];
    for (i, m) in metrics.iter().enumerate() {
        meter
            .try_record(UsageEvent {
                tenant,
                metric: *m,
                quantity: i as u64 + 1,
                at,
            })
            .await
            .unwrap();
    }
    let from = at - Duration::seconds(1);
    let to = at + Duration::seconds(1);
    let fresh = PgMeter::new(db.reconnect().await);
    let totals = fresh.try_totals(tenant, from, to).await.unwrap();
    assert_eq!(totals.len(), metrics.len());
    for (i, m) in metrics.iter().enumerate() {
        assert_eq!(totals.get(m), Some(&(i as u64 + 1)), "{m:?}");
    }

    // A huge quantity saturates instead of failing.
    meter
        .try_record(UsageEvent {
            tenant,
            metric: Metric::StorageBytes,
            quantity: u64::MAX,
            at,
        })
        .await
        .unwrap();
    meter
        .try_record(UsageEvent {
            tenant,
            metric: Metric::StorageBytes,
            quantity: u64::MAX,
            at,
        })
        .await
        .unwrap();
    let totals = meter.try_totals(tenant, from, to).await.unwrap();
    assert_eq!(totals.get(&Metric::StorageBytes), Some(&(i64::MAX as u64)));
    db.cleanup().await;
}

#[tokio::test]
async fn metered_chat_records_into_postgres() {
    let Some(db) = TestDb::migrated("metered_chat_records_into_postgres").await else {
        return;
    };
    let meter = PgMeter::new(db.pool.clone());
    let tenant = TenantId::new();
    let mock = Arc::new(MockChat::new().with_handler(|_| {
        Ok(ChatResponse {
            text: "reply".into(),
            json: None,
            usage: Usage {
                input_tokens: 120,
                output_tokens: 45,
            },
            model: "mock".into(),
        })
    }));
    let inner: Arc<dyn ChatModel> = mock;
    let metered = MeteredChat::new(inner, Arc::new(meter.clone()), tenant);
    metered
        .chat(ChatRequest::new(Purpose::Interview, "hello"))
        .await
        .unwrap();
    let from = Utc.with_ymd_and_hms(2000, 1, 1, 0, 0, 0).unwrap();
    let to = Utc.with_ymd_and_hms(3000, 1, 1, 0, 0, 0).unwrap();
    let totals = meter.totals(tenant, from, to).await;
    assert_eq!(totals.get(&Metric::InputTokens), Some(&120));
    assert_eq!(totals.get(&Metric::OutputTokens), Some(&45));
    assert!(meter.totals(TenantId::new(), from, to).await.is_empty());
    db.cleanup().await;
}
