#![allow(clippy::unwrap_used)]

mod common;
use common::tenant;

use std::sync::Arc;

use chrono::{Duration, TimeZone, Utc};
use ko_control::{MemoryMeter, Meter, MeteredChat, Metric, TenantStatus, UsageEvent};
use ko_kernel::TenantId;
use ko_models::{ChatModel, ChatRequest, ChatResponse, MockChat, ModelError, Purpose, Usage};

fn request() -> ChatRequest {
    ChatRequest::new(Purpose::Interview, "hello")
}

#[tokio::test]
async fn metered_chat_records_tokens_only_on_success() {
    let tenant_id = tenant("acme", &[], false, TenantStatus::Active).id;
    let meter = MemoryMeter::new();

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
    mock.push_error("upstream failed");
    let inner: Arc<dyn ChatModel> = mock.clone();
    let metered = MeteredChat::new(inner, Arc::new(meter.clone()), tenant_id);

    // Forwards info unchanged.
    assert_eq!(metered.info(), mock.info());

    // A failed call records nothing and surfaces the error.
    let err = metered.chat(request()).await.unwrap_err();
    assert!(matches!(err, ModelError::Scripted(_)));
    let from = Utc.with_ymd_and_hms(2000, 1, 1, 0, 0, 0).unwrap();
    let to = Utc.with_ymd_and_hms(3000, 1, 1, 0, 0, 0).unwrap();
    assert!(meter.totals(tenant_id, from, to).await.is_empty());

    // A successful call records exactly two events with the reported usage.
    let response = metered.chat(request()).await.unwrap();
    assert_eq!(response.text, "reply");
    assert_eq!(mock.requests().len(), 2);
    let totals = meter.totals(tenant_id, from, to).await;
    assert_eq!(totals.get(&Metric::InputTokens), Some(&120));
    assert_eq!(totals.get(&Metric::OutputTokens), Some(&45));
    assert_eq!(totals.len(), 2);
}

#[tokio::test]
async fn meter_totals_interval_and_tenant_isolation() {
    let meter = MemoryMeter::new();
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
    meter.record(event(a, Metric::Questions, 3, t1)).await; // end-exclusive below
    meter
        .record(event(a, Metric::Questions, 5, t1 - Duration::seconds(1)))
        .await;
    meter.record(event(a, Metric::SkillRuns, 1, t0)).await;
    meter.record(event(b, Metric::Questions, 100, t0)).await;
    meter.record(event(a, Metric::Questions, 1000, t2)).await;

    // [t0, t1): includes t0 (inclusive), excludes t1 (exclusive).
    let totals = meter.totals(a, t0, t1).await;
    assert_eq!(totals.get(&Metric::Questions), Some(&7));
    assert_eq!(totals.get(&Metric::SkillRuns), Some(&1));
    assert_eq!(totals.len(), 2);

    // Tenant b sees only its own events.
    let totals_b = meter.totals(b, t0, t2).await;
    assert_eq!(totals_b.get(&Metric::Questions), Some(&100));
    assert_eq!(totals_b.len(), 1);

    // Empty interval and unknown tenant.
    assert!(meter.totals(a, t2, t2).await.is_empty());
    assert!(meter.totals(TenantId::new(), t0, t2).await.is_empty());
}
