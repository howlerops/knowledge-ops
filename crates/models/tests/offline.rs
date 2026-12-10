#![allow(clippy::unwrap_used)]
use ko_models::*;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

fn resp(text: &str) -> ChatResponse {
    ChatResponse {
        text: text.into(),
        json: None,
        usage: Usage::default(),
        model: "h".into(),
    }
}

#[tokio::test]
async fn mock_queue_then_handler_and_records_requests() {
    let m = MockChat::new().with_handler(|r| Ok(resp(&format!("echo:{}", r.messages[0].content))));
    m.push_text("one")
        .push_json(json!({"a":1}))
        .push_error("bad");
    let q = |s: &str| ChatRequest::new(Purpose::Answer, s);
    assert_eq!(m.chat(q("1")).await.unwrap().text, "one");
    let j = m.chat(q("2").with_schema(json!({}))).await.unwrap();
    assert_eq!(j.json, Some(json!({"a":1})));
    assert_eq!(j.text, "");
    assert!(matches!(m.chat(q("3")).await, Err(ModelError::Scripted(s)) if s == "bad"));
    assert_eq!(m.chat(q("4")).await.unwrap().text, "echo:4");
    let reqs = m.requests();
    assert_eq!(reqs.len(), 4);
    assert_eq!(reqs[3].messages[0].content, "4");
    // mismatched push kinds are returned as pushed
    m.push_text("t");
    assert_eq!(
        m.chat(q("5").with_schema(json!({}))).await.unwrap().json,
        None
    );
    // no handler, empty queue
    let bare = MockChat::new();
    assert!(matches!(
        bare.chat(q("x")).await,
        Err(ModelError::Scripted(_))
    ));
    assert!(bare.info().self_hosted);
}

#[test]
fn fingerprint_stable_and_sensitive() {
    let base = || ChatRequest::new(Purpose::Answer, "hello").with_system("s");
    assert_eq!(base().fingerprint(), base().fingerprint());
    assert_eq!(base().fingerprint().len(), 64);
    let fp = base().fingerprint();
    assert_ne!(
        fp,
        ChatRequest::new(Purpose::Summary, "hello")
            .with_system("s")
            .fingerprint()
    );
    assert_ne!(
        fp,
        ChatRequest::new(Purpose::Answer, "hellp")
            .with_system("s")
            .fingerprint()
    );
    assert_ne!(fp, base().with_system("t").fingerprint());
    assert_ne!(fp, base().with_max_tokens(5).fingerprint());
    assert_ne!(fp, base().with_schema(json!({})).fingerprint());
    let mut t = base();
    t.temperature = Some(0.1);
    assert_ne!(fp, t.fingerprint());
    // schema key order does not matter
    let a = base().with_schema(json!({"a":1,"b":2}));
    let b = base().with_schema(serde_json::from_str(r#"{"b":2,"a":1}"#).unwrap());
    assert_eq!(a.fingerprint(), b.fingerprint());
}

#[tokio::test]
async fn recorded_replay_and_record_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let inner = Arc::new(MockChat::new());
    inner.push_json(json!({"k":"v"}));
    let rec = RecordedChat::record(dir.path().join("fx"), inner.clone());
    let req = ChatRequest::new(Purpose::Skill, "q").with_schema(json!({"type":"object"}));
    let live = rec.chat(req.clone()).await.unwrap();
    assert!(
        dir.path()
            .join("fx")
            .join(format!("{}.json", req.fingerprint()))
            .exists()
    );
    let replay = RecordedChat::replay(dir.path().join("fx"));
    assert_eq!(replay.chat(req).await.unwrap(), live);
    assert!(replay.info().self_hosted);
    assert_eq!(inner.requests().len(), 1);
}

#[tokio::test]
async fn recorded_missing_fixture() {
    let dir = tempfile::tempdir().unwrap();
    let replay = RecordedChat::replay(dir.path());
    let e = replay
        .chat(ChatRequest::new(Purpose::Skill, "q"))
        .await
        .unwrap_err();
    assert!(matches!(e, ModelError::NoFixture(_)));
}

#[tokio::test]
async fn hash_embedder_properties() {
    let e = HashEmbedder::new(128);
    assert_eq!(e.dimensions(), 128);
    let texts: Vec<String> = [
        "the cat sat on the mat",
        "a cat on a mat",
        "quarterly revenue forecast",
        "",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let v = e.embed(&texts).await.unwrap();
    assert_eq!(v, e.embed(&texts).await.unwrap());
    for x in &v[..3] {
        assert_eq!(x.len(), 128);
        let n: f32 = x.iter().map(|a| a * a).sum::<f32>().sqrt();
        assert!((n - 1.0).abs() < 1e-5);
    }
    assert!(v[3].iter().all(|x| *x == 0.0));
    assert!(cosine(&v[0], &v[1]) > cosine(&v[0], &v[2]));
    assert!((cosine(&v[0], &v[0]) - 1.0).abs() < 1e-5);
    assert_eq!(cosine(&v[3], &v[0]), 0.0);
    assert!(e.info().self_hosted);
}

struct Cloud(ProviderInfo);
#[async_trait::async_trait]
impl ChatModel for Cloud {
    fn info(&self) -> ProviderInfo {
        self.0.clone()
    }
    async fn chat(&self, _r: ChatRequest) -> Result<ChatResponse, ModelError> {
        Ok(resp("x"))
    }
}

#[test]
fn regulated_mode_validation() {
    let info = |sh, ag| ProviderInfo {
        name: "cloud".into(),
        model: "m".into(),
        self_hosted: sh,
        covered_by_agreement: ag,
    };
    let set = ModelSet::offline(Arc::new(MockChat::new()));
    assert!(set.validate(true).is_ok());
    let bad = ModelSet::offline(Arc::new(Cloud(info(false, false))));
    assert!(bad.validate(false).is_ok());
    match bad.validate(true) {
        Err(ModelError::NotPermitted(m)) => assert!(m.contains("cloud")),
        other => panic!("{other:?}"),
    }
    assert!(
        ModelSet::offline(Arc::new(Cloud(info(false, true))))
            .validate(true)
            .is_ok()
    );
    assert!(
        ModelSet::offline(Arc::new(Cloud(info(true, false))))
            .validate(true)
            .is_ok()
    );
    // a non-compliant embedder is caught too
    let mut mixed = ModelSet::offline(Arc::new(MockChat::new()));
    mixed.embedder = Arc::new(OpenAiCompatEmbedder::new("http://x", None, "e", 4));
    assert!(matches!(
        mixed.validate(true),
        Err(ModelError::NotPermitted(_))
    ));
}

#[derive(Debug, Deserialize, PartialEq)]
struct Out {
    n: u32,
}

#[test]
fn chat_response_parse_typed() {
    let mut r = resp("");
    r.json = Some(json!({"n":5}));
    assert_eq!(r.parse::<Out>().unwrap(), Out { n: 5 });
    r.json = Some(json!({"n":"x"}));
    assert!(matches!(
        r.parse::<Out>(),
        Err(ModelError::SchemaViolation(_))
    ));
    let t = resp("{\"n\":9}");
    assert_eq!(t.parse::<Out>().unwrap(), Out { n: 9 });
}
