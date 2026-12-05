#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Model providers as a tenant setting (spec 0038): the routes, the write-only key, the
//! address rules, the connection test against an in-process fake provider, attribution.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::{FakeMode, FakeProvider, Resp, World, claim};
use ko_control::HostPolicy;
use serde_json::{Value, json};

const KEY: &str = "sk-live-VERY-SECRET-0123456789";
const ADMIN: &str = "admin-acme";
const SETTINGS: &str = "/v1/settings/models";
const TEST: &str = "/v1/settings/models/test";

fn private_ok() -> HostPolicy {
    HostPolicy {
        allow_private: true,
    }
}

async fn put(w: &World, token: &str, body: Value) -> Resp {
    w.send(Method::PUT, SETTINGS, Some(token), Some(body)).await
}

fn self_hosted(f: &FakeProvider, model: &str, key: Option<&str>) -> Value {
    let mut b = json!({ "preset": "self-hosted", "base_url": f.base_url, "model": model });
    if let Some(k) = key {
        b["api_key"] = json!(k);
    }
    b
}

use common::FakeProvider as F;

/// Everything every response of a scenario said, to look for a key in.
#[derive(Default)]
struct Transcript(Vec<String>);

impl Transcript {
    fn add(&mut self, r: &Resp) {
        self.0.push(format!("{} {}", r.status, r.text()));
        self.0.push(format!("{:?}", r.headers));
    }
    fn assert_clean(&self, secret: &str) {
        for t in &self.0 {
            assert!(!t.contains(secret), "secret in a response: {t}");
        }
    }
}

#[tokio::test]
async fn presets_render_with_the_evidence_from_our_evals() {
    let w = World::new();
    w.tenant("acme").await;
    let r = w.get(SETTINGS, ADMIN).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let v = r.json();
    assert_eq!(v["settings"], Value::Null);
    assert_eq!(v["key_set"], false);
    assert_eq!(v["regulated"], false);
    assert_eq!(v["source"], "server_default");
    let presets = v["presets"].as_array().unwrap();
    let ids: Vec<&str> = presets.iter().map(|p| p["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["anthropic", "openai", "zai", "self-hosted", "custom"]);
    let by = |id: &str| presets.iter().find(|p| p["id"] == id).unwrap();
    assert_eq!(by("anthropic")["suggested_model"], "claude-fable-5-2");
    assert_eq!(by("anthropic")["default"], true);
    assert_eq!(
        by("anthropic")["evaluation"],
        Value::Null,
        "not evaluated by us yet"
    );
    assert_eq!(by("openai")["base_url"], "https://api.openai.com");
    assert_eq!(by("zai")["base_url"], "https://api.z.ai/api/coding/paas/v4");
    assert_eq!(by("zai")["suggested_model"], "glm-5.4");
    assert_eq!(by("self-hosted")["base_url_editable"], true);
    assert_eq!(by("custom")["base_url_editable"], true);
    assert_eq!(by("zai")["base_url_editable"], false);
    assert_eq!(presets.iter().filter(|p| p["default"] == true).count(), 1);
    // The evidence is the embedded evals/summary.json: counts that add up.
    let e = &by("zai")["evaluation"];
    assert!(e["runs"].as_u64().unwrap() >= 1, "{e}");
    assert!(e["checks_total"].as_u64().unwrap() >= e["checks_passed"].as_u64().unwrap());
    assert!(e["fully_green_runs"].as_u64().unwrap() <= e["runs"].as_u64().unwrap());
    assert!(e["mean_seconds"].as_f64().unwrap() > 0.0);
    assert_eq!(e["last_run"].as_str().unwrap().len(), 10);
}

#[tokio::test]
async fn only_admins_reach_the_settings_and_anyone_sees_the_current_model() {
    let w = World::new();
    let f = w.tenant("acme").await;
    let (_, ben) = w.member(&f, "Ben", None, &["member"]).await;
    for (method, uri, body) in [
        (Method::GET, SETTINGS, None),
        (
            Method::PUT,
            SETTINGS,
            Some(json!({ "preset": "zai", "model": "glm-5.4", "api_key": KEY })),
        ),
        (Method::DELETE, SETTINGS, None),
        (
            Method::POST,
            TEST,
            Some(json!({ "preset": "zai", "model": "glm-5.4", "api_key": KEY })),
        ),
    ] {
        let r = w.send(method.clone(), uri, Some(&ben), body.clone()).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{method} {uri}");
        assert!(!r.text().contains(KEY));
        let r = w.send(method.clone(), uri, None, body).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{method} {uri}");
    }
    // A refused change changed nothing.
    let v = w.get(SETTINGS, ADMIN).await.json();
    assert_eq!(v["settings"], Value::Null);
    assert_eq!(v["key_set"], false);

    let me = w.get("/v1/models/current", &ben).await;
    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(me.json()["provider"], "mock");
    assert_eq!(me.json()["model"], "mock");
    assert_eq!(me.json()["evaluation"], Value::Null);
    assert_eq!(
        w.get("/v1/models/current", "nope").await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn save_read_keep_the_key_and_reset() {
    let w = World::new();
    w.tenant("acme").await;
    let mut all = Transcript::default();

    let r = put(
        &w,
        ADMIN,
        json!({ "preset": "zai", "model": " glm-5.4 ", "api_key": KEY }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    all.add(&r);
    let v = r.json();
    assert_eq!(v["key_set"], true);
    assert_eq!(v["settings"]["preset"], "zai");
    assert_eq!(v["settings"]["model"], "glm-5.4");
    assert_eq!(
        v["settings"]["base_url"],
        "https://api.z.ai/api/coding/paas/v4"
    );
    assert_eq!(v["settings"]["covered_by_agreement"], false);
    assert!(v["settings"]["updated_at"].is_string());
    assert!(v["settings"]["updated_by"].is_string());

    let r = w.get(SETTINGS, ADMIN).await;
    all.add(&r);
    let v = r.json();
    assert_eq!(v["source"], "tenant");
    assert_eq!(v["key_set"], true);
    assert_eq!(v["settings"]["model"], "glm-5.4");
    assert!(v.get("api_key").is_none() && v["settings"].get("api_key").is_none());

    // The model that will answer is the saved one, with its evidence.
    let cur = w.get("/v1/models/current", ADMIN).await.json();
    assert_eq!(cur["provider"], "openai-compat");
    assert_eq!(cur["model"], "glm-5.4");
    assert!(cur["evaluation"]["runs"].as_u64().unwrap() >= 1, "{cur}");

    // A model nobody evaluated has no evidence; leaving the key out keeps it.
    let r = put(
        &w,
        ADMIN,
        json!({ "preset": "zai", "model": "glm-unknown" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    all.add(&r);
    assert_eq!(
        r.json()["key_set"],
        true,
        "an omitted key keeps the existing one"
    );
    let cur = w.get("/v1/models/current", ADMIN).await.json();
    assert_eq!(cur["model"], "glm-unknown");
    assert_eq!(cur["evaluation"], Value::Null);
    // An empty key counts as omitted.
    let r = put(
        &w,
        ADMIN,
        json!({ "preset": "zai", "model": "glm-5.4", "api_key": "" }),
    )
    .await;
    assert_eq!(r.json()["key_set"], true);

    // Reset: server default again, key gone.
    let r = w.send(Method::DELETE, SETTINGS, Some(ADMIN), None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let v = w.get(SETTINGS, ADMIN).await.json();
    assert_eq!(v["source"], "server_default");
    assert_eq!(v["settings"], Value::Null);
    assert_eq!(v["key_set"], false);
    assert_eq!(
        w.get("/v1/models/current", ADMIN).await.json()["model"],
        "mock"
    );
    // Idempotent.
    let r = w.send(Method::DELETE, SETTINGS, Some(ADMIN), None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    all.assert_clean(KEY);
}

#[tokio::test]
async fn bad_input_is_a_400_with_a_fixed_message_and_never_echoes_the_key() {
    let w = World::new();
    w.tenant("acme").await;
    let mut all = Transcript::default();
    let cases = [
        (json!({ "preset": "nope", "model": "m" }), "unknown_preset"),
        (json!({ "preset": "zai", "model": "  " }), "bad_request"),
        (
            json!({ "preset": "zai", "model": "line\nbreak" }),
            "bad_request",
        ),
        (json!({ "preset": "custom", "model": "m" }), "bad_base_url"),
        (
            json!({ "preset": "custom", "model": "m", "base_url": "http://api.example.com" }),
            "bad_base_url",
        ),
        (
            json!({ "preset": "custom", "model": "m", "base_url": "ftp://api.example.com" }),
            "bad_base_url",
        ),
        (
            json!({ "preset": "custom", "model": "m", "base_url": "not a url" }),
            "bad_base_url",
        ),
        (
            json!({ "preset": "custom", "model": "m", "base_url": "https://user:pw@api.example.com" }),
            "bad_base_url",
        ),
        // The key must be one token: no spaces or control characters.
        (
            json!({ "preset": "zai", "model": "m", "api_key": format!("{KEY} extra") }),
            "bad_request",
        ),
        (
            json!({ "preset": "zai", "model": "m", "api_key": format!("{KEY}\nX-Evil: 1") }),
            "bad_request",
        ),
        // Anthropic has no key from the server for a tenant: it must be given.
        (
            json!({ "preset": "anthropic", "model": "claude-fable-5-2" }),
            "api_key_required",
        ),
    ];
    for (body, code) in cases {
        let r = put(&w, ADMIN, body.clone()).await;
        all.add(&r);
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{body}: {}", r.text());
        assert_eq!(r.json()["code"], code, "{body}");
    }
    // Wrong types are a 400 in the API format too.
    let r = put(&w, ADMIN, json!({ "preset": 3 })).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // Nothing was stored.
    let v = w.get(SETTINGS, ADMIN).await.json();
    assert_eq!(v["source"], "server_default");
    assert_eq!(v["key_set"], false);
    all.assert_clean(KEY);
}

#[tokio::test]
async fn internal_addresses_are_refused_unless_self_hosted_and_the_operator_allows_it() {
    let internal = [
        "https://127.0.0.1",
        "https://localhost",
        "https://app.localhost",
        "https://[::1]",
        "https://10.1.2.3",
        "https://172.16.0.9",
        "https://192.168.1.10",
        "https://169.254.169.254",
        "https://169.254.169.254/latest/meta-data",
        "https://metadata.google.internal",
        "https://[fd00:ec2::254]",
        "https://[::ffff:127.0.0.1]",
        "https://[::ffff:a9fe:a9fe]",
        "https://[fe80::1]",
        "https://0.0.0.0",
        "https://2130706433",
        "https://0x7f.0.0.1",
        "https://127.1",
        "https://printer.local",
    ];
    // Without the operator's flag: refused for every preset, self-hosted included.
    let w = World::new();
    w.tenant("acme").await;
    for url in internal {
        for preset in ["custom", "self-hosted"] {
            let r = put(
                &w,
                ADMIN,
                json!({ "preset": preset, "model": "m", "base_url": url, "api_key": KEY }),
            )
            .await;
            assert_eq!(r.status, StatusCode::BAD_REQUEST, "{preset} {url}");
            assert_eq!(r.json()["code"], "bad_base_url", "{preset} {url}");
            assert!(
                !r.text().contains(KEY) && !r.text().contains("169.254"),
                "{}",
                r.text()
            );
            // The same through the test endpoint: refused before any call.
            let r = w
                .post(
                    TEST,
                    ADMIN,
                    json!({ "preset": preset, "model": "m", "base_url": url, "api_key": KEY }),
                )
                .await;
            assert_eq!(r.status, StatusCode::BAD_REQUEST, "test {preset} {url}");
            w.advance(Duration::from_secs(6));
        }
    }
    assert_eq!(
        w.get(SETTINGS, ADMIN).await.json()["source"],
        "server_default"
    );

    // With the flag, only the self-hosted preset may use a private host; custom never,
    // and link-local and unspecified addresses (the cloud metadata address) never.
    let w = World::with_host_policy(private_ok());
    w.tenant("acme").await;
    for url in internal {
        let r = put(
            &w,
            ADMIN,
            json!({ "preset": "custom", "model": "m", "base_url": url }),
        )
        .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "custom {url}");
    }
    for url in [
        "https://169.254.169.254",
        "http://169.254.169.254/latest",
        "https://[fe80::1]",
        "https://[::ffff:a9fe:a9fe]",
        "https://0.0.0.0",
    ] {
        let r = put(
            &w,
            ADMIN,
            json!({ "preset": "self-hosted", "model": "m", "base_url": url }),
        )
        .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "self-hosted {url}");
    }
    for url in [
        "http://127.0.0.1:8000",
        "http://10.1.2.3:8000",
        "https://localhost:8443",
        "http://[::1]:9",
    ] {
        let r = put(
            &w,
            ADMIN,
            json!({ "preset": "self-hosted", "model": "m", "base_url": url }),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "self-hosted {url}: {}", r.text());
    }
    // A public host over plain http is still refused.
    let r = put(
        &w,
        ADMIN,
        json!({ "preset": "self-hosted", "model": "m", "base_url": "http://8.8.8.8" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_regulated_tenant_may_only_use_self_hosted_or_covered_providers() {
    let w = World::with_host_policy(private_ok());
    let fake = F::start().await;
    w.regulated_tenant("acme").await;
    assert_eq!(w.get(SETTINGS, ADMIN).await.json()["regulated"], true);

    let r = put(
        &w,
        ADMIN,
        json!({ "preset": "zai", "model": "glm-5.4", "api_key": KEY }),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text());
    let v = r.json();
    assert_eq!(v["code"], "not_permitted_in_regulated_mode");
    assert!(v["error"].as_str().unwrap().contains("self-hosted"), "{v}");
    assert!(v["error"].as_str().unwrap().contains("agreement"), "{v}");
    assert!(!r.text().contains(KEY));
    let v = w.get(SETTINGS, ADMIN).await.json();
    assert_eq!(
        (v["source"].as_str(), v["key_set"].as_bool()),
        (Some("server_default"), Some(false))
    );

    // Covered by an agreement, or self-hosted: allowed.
    let r = put(
        &w,
        ADMIN,
        json!({ "preset": "zai", "model": "glm-5.4", "api_key": KEY, "covered_by_agreement": true }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["settings"]["covered_by_agreement"], true);
    let r = put(&w, ADMIN, self_hosted(&fake, "local-model", None)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    // A custom service is not self-hosted: refused without an agreement.
    let r = put(
        &w,
        ADMIN,
        json!({ "preset": "custom", "model": "m", "base_url": "https://api.example.com" }),
    )
    .await;
    assert_eq!(r.json()["code"], "not_permitted_in_regulated_mode");
}

#[tokio::test]
async fn the_connection_test_reports_success_and_each_failure_kind() {
    let w = World::with_host_policy(private_ok());
    let fake = F::start().await;
    w.tenant("acme").await;
    let mut all = Transcript::default();
    let test = |body: Value| {
        let w = &w;
        async move {
            let r = w.post(TEST, ADMIN, body).await;
            w.advance(Duration::from_secs(6));
            r
        }
    };

    // Success, with a key given for this test only.
    let r = test(self_hosted(&fake, "fake-model", Some(KEY))).await;
    all.add(&r);
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let v = r.json();
    assert_eq!(v["ok"], true);
    assert_eq!(v["structured_output"], true);
    assert_eq!(v["model_reported"], "fake-model");
    assert!(v["latency_ms"].is_u64(), "{v}");
    assert!(v.get("error_kind").is_none(), "{v}");
    let seen = fake.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(
        seen[0].authorization.as_deref(),
        Some(&*format!("Bearer {KEY}"))
    );
    assert_eq!(seen[0].body["model"], "fake-model");
    assert!(
        seen[0].body["response_format"].is_object(),
        "a structured call"
    );
    // Nothing was stored by a test.
    let s = w.get(SETTINGS, ADMIN).await.json();
    assert_eq!(
        (s["source"].as_str(), s["key_set"].as_bool()),
        (Some("server_default"), Some(false))
    );

    // The saved key is used when the test carries none.
    let r = put(&w, ADMIN, self_hosted(&fake, "fake-model", Some(KEY))).await;
    all.add(&r);
    assert_eq!(r.status, StatusCode::OK);
    let r =
        test(json!({ "preset": "self-hosted", "base_url": fake.base_url, "model": "fake-model" }))
            .await;
    all.add(&r);
    assert_eq!(r.json()["ok"], true);
    assert_eq!(
        fake.seen().last().unwrap().authorization.as_deref(),
        Some(&*format!("Bearer {KEY}"))
    );

    // A reply that is JSON but not the requested shape: reached, not structured.
    fake.set_mode(FakeMode::WrongShape);
    let r = test(self_hosted(&fake, "fake-model", None)).await;
    all.add(&r);
    assert_eq!(r.json()["ok"], true);
    assert_eq!(r.json()["structured_output"], false);

    // Each error kind, from a provider that echoes our credential in its error body.
    for (mode, kind) in [
        (FakeMode::Status(401), "unauthorized"),
        (FakeMode::Status(403), "unauthorized"),
        (FakeMode::Status(404), "not_found"),
        (FakeMode::Status(429), "rate_limited"),
        (FakeMode::Status(500), "bad_response"),
        (FakeMode::NotJson, "bad_response"),
        (FakeMode::NoMessage, "bad_response"),
    ] {
        fake.set_mode(mode.clone());
        let r = test(self_hosted(&fake, "fake-model", Some(KEY))).await;
        all.add(&r);
        assert_eq!(r.status, StatusCode::OK, "{mode:?}: {}", r.text());
        let v = r.json();
        assert_eq!(v["ok"], false, "{mode:?}");
        assert_eq!(v["error_kind"], kind, "{mode:?}");
        assert_eq!(v["structured_output"], false);
        assert_eq!(v["model_reported"], Value::Null);
        // Never the provider's body.
        assert!(!r.text().contains("rejected credential"), "{}", r.text());
    }

    // Unreachable: nothing listens at that address any more.
    let gone = {
        let dead = F::start().await;
        dead.base_url.clone()
    };
    let r =
        test(json!({ "preset": "self-hosted", "base_url": gone, "model": "m", "api_key": KEY }))
            .await;
    all.add(&r);
    assert_eq!(r.json()["ok"], false);
    assert_eq!(r.json()["error_kind"], "unreachable");
    all.assert_clean(KEY);
}

#[tokio::test]
async fn the_connection_test_is_limited_to_one_call_per_five_seconds_per_tenant() {
    let w = World::with_host_policy(private_ok());
    let fake = F::start().await;
    w.tenant("acme").await;
    w.tenant("beta").await;
    let body = self_hosted(&fake, "fake-model", None);
    assert_eq!(
        w.post(TEST, ADMIN, body.clone()).await.status,
        StatusCode::OK
    );
    w.advance(Duration::from_secs(2));
    let r = w.post(TEST, ADMIN, body.clone()).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r.json()["code"], "rate_limited");
    assert_eq!(r.json()["details"]["retry_after_seconds"], 4);
    assert_eq!(fake.seen().len(), 1, "a limited test makes no call");
    // Another tenant has its own allowance.
    assert_eq!(
        w.post(TEST, "admin-beta", body.clone()).await.status,
        StatusCode::OK
    );
    w.advance(Duration::from_secs(3));
    assert_eq!(w.post(TEST, ADMIN, body).await.status, StatusCode::OK);
    assert_eq!(fake.seen().len(), 3);
}

#[tokio::test]
async fn a_change_is_a_ledger_entry_with_the_provider_and_model_but_not_the_key() {
    let w = World::new();
    let f = w.tenant("acme").await;
    let r = put(
        &w,
        ADMIN,
        json!({ "preset": "zai", "model": "glm-5.4", "api_key": KEY }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let r = w.send(Method::DELETE, SETTINGS, Some(ADMIN), None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let ledger = w.get("/v1/ledger?limit=50", ADMIN).await;
    assert_eq!(ledger.status, StatusCode::OK);
    assert!(
        !ledger.text().contains(KEY),
        "the ledger must not carry the key"
    );
    let commits = ledger.json()["commits"].as_array().unwrap().clone();
    let set = commits
        .iter()
        .find(|c| c["message"] == "model settings: openai-compat glm-5.4")
        .unwrap_or_else(|| panic!("no entry for the change in {commits:?}"));
    assert_eq!(set["actor"]["person"], json!(f.admin));
    assert!(
        commits
            .iter()
            .any(|c| c["message"] == "model settings: reset to the server default")
    );
    // The change is the newest-first order: the reset comes before the set.
    let pos = |m: &str| commits.iter().position(|c| c["message"] == m).unwrap();
    assert!(
        pos("model settings: reset to the server default")
            < pos("model settings: openai-compat glm-5.4")
    );
}

#[tokio::test]
async fn the_key_never_appears_in_a_response_a_log_line_a_debug_print_or_the_ledger() {
    use std::io::Write;
    use tracing_subscriber::fmt::MakeWriter;

    #[derive(Clone, Default)]
    struct Logs(Arc<Mutex<Vec<u8>>>);
    impl Write for Logs {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl<'a> MakeWriter<'a> for Logs {
        type Writer = Logs;
        fn make_writer(&'a self) -> Logs {
            self.clone()
        }
    }
    let logs = Logs::default();
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(logs.clone())
            .finish(),
    );

    let w = World::with_host_policy(private_ok());
    let fake = F::start().await;
    let f = w.tenant("acme").await;
    w.tenant_claim(
        &f,
        f.admin,
        "Acme renews every January.",
        claim("renewal", "January", "Acme renews every January."),
    )
    .await;
    let mut all = Transcript::default();

    let r = put(&w, ADMIN, self_hosted(&fake, "fake-model", Some(KEY))).await;
    all.add(&r);
    all.add(&w.get(SETTINGS, ADMIN).await);
    all.add(&w.get("/v1/models/current", ADMIN).await);
    all.add(&w.get("/v1/me", ADMIN).await);
    all.add(&w.get("/v1/ledger?limit=100", ADMIN).await);
    // A provider that rejects the credential and echoes it: a test, and a real question.
    fake.set_mode(FakeMode::Status(401));
    let r = w
        .post(
            TEST,
            ADMIN,
            json!({ "preset": "self-hosted", "base_url": fake.base_url, "model": "m" }),
        )
        .await;
    all.add(&r);
    w.advance(Duration::from_secs(6));
    let events = w.ask(ADMIN, "When does Acme renew?").await;
    let text = format!("{events:?}");
    assert!(events.iter().any(|(e, _)| e == "error"), "{text}");
    assert!(!text.contains(KEY), "{text}");
    // Bad requests while a key is stored.
    all.add(&put(&w, ADMIN, json!({ "preset": "custom", "model": "m", "base_url": "https://127.0.0.1", "api_key": KEY })).await);
    all.assert_clean(KEY);

    // Debug output of everything that holds settings or models.
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let settings =
        w.rt.tenant_models()
            .unwrap()
            .settings(f.tenant)
            .await
            .unwrap();
    let debug = format!("{:?} {:?} {:?}", settings, rt.models, rt.tenant);
    assert!(!debug.contains(KEY), "{debug}");

    let captured = String::from_utf8_lossy(&logs.0.lock().unwrap()).into_owned();
    // The capture works: the failed question logged the provider error (without its body).
    assert!(
        captured.contains("model provider error"),
        "no log captured: {captured}"
    );
    assert!(
        !captured.contains(KEY),
        "a log line carries the key: {captured}"
    );
}

#[tokio::test]
async fn one_tenant_never_reads_or_uses_another_tenants_settings_or_key() {
    let w = World::with_host_policy(private_ok());
    let fake = F::start().await;
    w.tenant("acme").await;
    w.tenant("beta").await;
    let r = put(&w, ADMIN, self_hosted(&fake, "acme-model", Some(KEY))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());

    // Beta sees the server default and no key.
    let v = w.get(SETTINGS, "admin-beta").await.json();
    assert_eq!(v["source"], "server_default");
    assert_eq!(v["settings"], Value::Null);
    assert_eq!(v["key_set"], false);
    assert_eq!(
        w.get("/v1/models/current", "admin-beta").await.json()["model"],
        "mock"
    );
    // Beta's test with no key of its own sends none: Acme's key is not available to it.
    let r = w
        .post(
            TEST,
            "admin-beta",
            json!({ "preset": "self-hosted", "base_url": fake.base_url, "model": "m" }),
        )
        .await;
    assert_eq!(r.json()["ok"], true);
    assert_eq!(fake.seen().last().unwrap().authorization, None);
    // Beta changing its own settings leaves Acme's alone, and its reset too.
    let r = put(
        &w,
        "admin-beta",
        json!({ "preset": "zai", "model": "glm-5.4", "api_key": "sk-beta-key" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = w
        .send(Method::DELETE, SETTINGS, Some("admin-beta"), None)
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let v = w.get(SETTINGS, ADMIN).await.json();
    assert_eq!(v["settings"]["model"], "acme-model");
    assert_eq!(v["key_set"], true);
    // An admin's token never selects another tenant: a body field cannot either.
    let r = put(
        &w,
        "admin-beta",
        json!({ "preset": "zai", "model": "x", "tenant": "acme", "tenant_id": "acme" }),
    )
    .await;
    assert!(r.status == StatusCode::OK || r.status == StatusCode::BAD_REQUEST);
    assert_eq!(
        w.get(SETTINGS, ADMIN).await.json()["settings"]["model"],
        "acme-model"
    );
}

#[tokio::test]
async fn two_tenants_with_different_providers_each_answer_with_their_own() {
    let w = World::with_host_policy(private_ok());
    let (fa, fb) = (F::start().await, F::start().await);
    let a = w.tenant("acme").await;
    let b = w.tenant("beta").await;
    let c = w.tenant("gamma").await;
    for f in [&a, &b, &c] {
        w.tenant_claim(
            f,
            f.admin,
            "Acme renews every January.",
            claim("renewal", "January", "Acme renews every January."),
        )
        .await;
    }
    assert_eq!(
        put(&w, "admin-acme", self_hosted(&fa, "model-a", Some("sk-a")))
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        put(&w, "admin-beta", self_hosted(&fb, "model-b", Some("sk-b")))
            .await
            .status,
        StatusCode::OK
    );

    let answer_model = |events: &[(String, Value)]| {
        let (_, data) = events
            .iter()
            .find(|(e, _)| e == "answer")
            .unwrap_or_else(|| panic!("no answer in {events:?}"));
        assert!(data["text"].as_str().unwrap().contains("January"), "{data}");
        data["model"].clone()
    };
    let ea = w.ask("admin-acme", "When does Acme renew?").await;
    assert_eq!(
        answer_model(&ea),
        json!({ "provider": "openai-compat", "model": "model-a" })
    );
    let eb = w.ask("admin-beta", "When does Acme renew?").await;
    assert_eq!(
        answer_model(&eb),
        json!({ "provider": "openai-compat", "model": "model-b" })
    );
    // A tenant with no setting keeps the server default (the scripted model).
    let ec = w.ask("admin-gamma", "When does Acme renew?").await;
    assert_eq!(
        answer_model(&ec),
        json!({ "provider": "mock", "model": "mock" })
    );

    // Each fake saw only its own tenant's key and calls.
    assert!(
        fa.seen()
            .iter()
            .all(|s| s.authorization.as_deref() == Some("Bearer sk-a"))
    );
    assert!(
        fb.seen()
            .iter()
            .all(|s| s.authorization.as_deref() == Some("Bearer sk-b"))
    );
    assert!(!fa.seen().is_empty() && !fb.seen().is_empty());
    // And the model that will answer says so, per tenant.
    assert_eq!(
        w.get("/v1/models/current", "admin-acme").await.json()["model"],
        "model-a"
    );
    assert_eq!(
        w.get("/v1/models/current", "admin-beta").await.json()["model"],
        "model-b"
    );
    assert_eq!(
        w.get("/v1/models/current", "admin-gamma").await.json()["model"],
        "mock"
    );

    // Switching back takes effect at once: the cache follows the setting.
    assert_eq!(
        w.send(Method::DELETE, SETTINGS, Some("admin-acme"), None)
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    let ea = w.ask("admin-acme", "When does Acme renew?").await;
    assert_eq!(
        answer_model(&ea),
        json!({ "provider": "mock", "model": "mock" })
    );
}

#[tokio::test]
async fn a_stored_turn_keeps_the_model_that_answered_it() {
    let w = World::with_host_policy(private_ok());
    let fake = F::start().await;
    let f = w.tenant("acme").await;
    w.tenant_claim(
        &f,
        f.admin,
        "Acme renews every January.",
        claim("renewal", "January", "Acme renews every January."),
    )
    .await;
    assert_eq!(
        put(&w, ADMIN, self_hosted(&fake, "model-a", Some("sk-a")))
            .await
            .status,
        StatusCode::OK
    );
    let t = w
        .post("/v1/threads", ADMIN, json!({ "title": "Renewals" }))
        .await
        .json()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = w
        .post(
            &format!("/v1/threads/{t}/ask"),
            ADMIN,
            json!({ "message": "When does Acme renew?" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let thread = w.get(&format!("/v1/threads/{t}"), ADMIN).await.json();
    let turn = &thread["turns"][0];
    let answer = turn["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["event"] == "answer")
        .unwrap();
    assert_eq!(
        answer["data"]["model"],
        json!({ "provider": "openai-compat", "model": "model-a" })
    );
}
