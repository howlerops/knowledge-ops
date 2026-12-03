//! The proof spec 0030 exists for: knowledge and tenants survive a restart on local disk.
//!
//! The router is driven in-process with a scripted model. Phase 1 builds a runtime over a
//! temp data directory (Omnigraph graphs, JSON tenant registry), bootstraps, interviews,
//! completes (inline worker ingests), asks and reads the ledger. Then everything is dropped,
//! a new runtime is built over the same directory and the same things are asserted again.
#![recursion_limit = "512"]
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use chrono::{DateTime, Utc};
use http_body_util::BodyExt;
use ko_api::{ApiState, DevBootstrap, dev_bootstrap, router};
use ko_control::{FileRegistry, MemoryMeter};
use ko_models::{ChatRequest, ChatResponse, MockChat, ModelError, ModelSet, Purpose, Usage};
use ko_policy::PolicySet;
use ko_skills::ActionRegistry;
use ko_store_omnigraph::{OmnigraphConfig, OmnigraphStore};
use ko_worker::{FixedModels, MemoryQueue, NoConnectors, Runtime, RuntimeParts};
use serde_json::{Value, json};
use tower::ServiceExt;

const TOKEN: &str = "dev-token-for-restart-test";
const QUESTION: &str = "What are Acme's payment terms?";
const STATEMENT: &str = "Acme pays net 30.";

fn ts() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

type Script = Arc<Mutex<VecDeque<Value>>>;

fn reply(v: Value) -> Result<ChatResponse, ModelError> {
    Ok(ChatResponse {
        text: String::new(),
        json: Some(v),
        usage: Usage {
            input_tokens: 10,
            output_tokens: 5,
        },
        model: "mock".into(),
    })
}

fn prompt(req: &ChatRequest) -> String {
    req.messages
        .iter()
        .map(|m| m.content.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

const STOP: &[&str] = &[
    "what", "are", "the", "is", "of", "does", "how", "who", "which", "and", "for",
];

fn terms(question: &str) -> Vec<String> {
    question
        .split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|w| w.len() >= 3 && !STOP.contains(&w.as_str()))
        .collect()
}

/// A model that answers from the numbered statements it was given, like a real one would.
fn answer(req: &ChatRequest) -> Value {
    let p = prompt(req);
    let mut numbered: Vec<(i64, String)> = Vec::new();
    for line in p.lines() {
        let Some(rest) = line.strip_prefix('[') else {
            continue;
        };
        let Some((n, tail)) = rest.split_once("] (") else {
            continue;
        };
        let Ok(n) = n.parse::<i64>() else { continue };
        let Some((_, statement)) = tail.split_once(") ") else {
            continue;
        };
        numbered.push((n, statement.to_owned()));
    }
    let question = p
        .lines()
        .find_map(|l| l.strip_prefix("Question: "))
        .unwrap_or_default()
        .to_owned();
    let wanted: Vec<String> = terms(&question)
        .into_iter()
        .filter(|t| t != "acme")
        .map(|t| t.chars().take(3).collect())
        .collect();
    numbered.retain(|(_, s)| {
        let s = s.to_lowercase();
        wanted.iter().any(|t| s.contains(t.as_str()))
    });
    let used: Vec<i64> = numbered.iter().map(|(n, _)| *n).collect();
    let text = if numbered.is_empty() {
        "I do not know.".to_owned()
    } else {
        numbered
            .iter()
            .map(|(n, s)| format!("{s} [{n}]"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    json!({ "answerable": !numbered.is_empty(), "answer": text, "used": used, "confidence": 0.9 })
}

fn goals_reply() -> Value {
    json!({
        "types": [{
            "name": "Company", "description": "A customer or supplier",
            "props": [
                { "name": "name", "kind": "text", "required": true, "description": "" },
                { "name": "payment_terms", "kind": "text", "required": false, "description": "" }
            ],
            "serves_goals": [], "half_life_days": null
        }],
        "relations": [],
        "rationale": "Customers."
    })
}

fn extraction(statement: &str, object: &str) -> Value {
    json!({
        "entities": [{ "ref": "acme", "type": "Company", "name": "Acme", "props": {} }],
        "claims": [{
            "subject": "acme", "predicate": "payment_terms", "object_ref": null,
            "object_value": object, "statement": statement, "kind": "fact", "source": 1
        }],
        "questions": []
    })
}

fn chat(script: Script) -> Arc<MockChat> {
    Arc::new(MockChat::new().with_handler(move |req| match req.purpose {
        Purpose::Extraction => match script.lock().unwrap().pop_front() {
            Some(v) => reply(v),
            None => Err(ModelError::Scripted("no extraction reply queued".into())),
        },
        Purpose::ConflictCheck => reply(json!({ "results": [] })),
        Purpose::Summary => reply(json!({ "summary": "Summary [1]" })),
        Purpose::Interview => reply(json!({ "message": "Tell me more.", "done": false })),
        Purpose::Router => {
            let question = prompt(req)
                .lines()
                .find_map(|l| l.strip_prefix("Question: "))
                .unwrap_or_default()
                .to_owned();
            reply(json!({
                "ack": "Looking into it.", "plan": "answer", "clarifying_question": null,
                "search_terms": terms(&question), "types": []
            }))
        }
        Purpose::Answer => reply(answer(req)),
        Purpose::Ontology => reply(goals_reply()),
        Purpose::Skill => reply(json!({ "output": "", "actions": [] })),
        Purpose::Memory => reply(json!({ "add": [], "update": [], "remove": [] })),
    }))
}

/// One server "process": a runtime over the data directory, and its router.
struct Server {
    router: Router,
    script: Script,
}

impl Server {
    /// Opens the store and registry on `dir` and bootstraps the dev tenant, like the binary.
    async fn start(dir: &Path) -> Self {
        let script: Script = Arc::default();
        let store = OmnigraphStore::open(OmnigraphConfig::new(
            dir.join("graphs").to_str().unwrap().to_owned(),
        ))
        .await
        .unwrap();
        let registry = FileRegistry::open(dir.join("tenants.json")).await.unwrap();
        let runtime = Runtime::new(RuntimeParts {
            store: Arc::new(store),
            registry: Arc::new(registry),
            meter: Arc::new(MemoryMeter::new()),
            models: Arc::new(FixedModels(ModelSet::offline(chat(script.clone())))),
            queue: Arc::new(MemoryQueue::new()),
            policies: PolicySet::default_policies(),
            connectors: Arc::new(NoConnectors),
            actions: ActionRegistry::new(),
            allowed_actions: BTreeSet::new(),
            vault: None,
            index: None,
        });
        let tokens = dev_bootstrap(
            &runtime,
            &DevBootstrap {
                tenant_slug: "dev".into(),
                admin_email: "admin@dev.example".into(),
                token: TOKEN.into(),
            },
            ts(),
        )
        .await
        .unwrap();
        let router = router(ApiState {
            runtime,
            auth: Arc::new(tokens),
            worker_inline: true,
        });
        Self { router, script }
    }

    async fn send(&self, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, String) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"));
        let req = match body {
            Some(b) => req
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(b.to_string()))
                .unwrap(),
            None => req.body(Body::empty()).unwrap(),
        };
        let response = self.router.clone().oneshot(req).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn get(&self, uri: &str) -> Value {
        let (status, text) = self.send(Method::GET, uri, None).await;
        assert_eq!(status, StatusCode::OK, "GET {uri}: {text}");
        serde_json::from_str(&text).unwrap()
    }

    async fn post(&self, uri: &str, body: Value, expect: StatusCode) -> Value {
        let (status, text) = self.send(Method::POST, uri, Some(body)).await;
        assert_eq!(status, expect, "POST {uri}: {text}");
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }

    /// One interview over HTTP; the extraction reply is scripted first.
    async fn interview(&self, topic: &str, reply_text: &str, extraction: Value) {
        self.script.lock().unwrap().push_back(extraction);
        let r = self
            .post(
                "/v1/interviews",
                json!({ "topic": topic, "mode": "text", "language": "en" }),
                StatusCode::CREATED,
            )
            .await;
        let id = r["id"].as_str().unwrap().to_owned();
        self.post(
            &format!("/v1/interviews/{id}/start"),
            json!({}),
            StatusCode::OK,
        )
        .await;
        self.post(
            &format!("/v1/interviews/{id}/reply?wait=25"),
            json!({ "text": reply_text, "language": "en", "confidential": false }),
            StatusCode::OK,
        )
        .await;
        self.post(
            &format!("/v1/interviews/{id}/complete?wait=25"),
            json!({}),
            StatusCode::OK,
        )
        .await;
    }

    /// The final `answer` event of `/v1/ask`.
    async fn ask(&self, question: &str) -> Value {
        let (status, text) = self
            .send(
                Method::POST,
                "/v1/ask",
                Some(json!({ "question": question })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{text}");
        let mut last = None;
        for block in text.split("\n\n") {
            let mut event = None;
            let mut data = Vec::new();
            for line in block.lines() {
                if let Some(e) = line.strip_prefix("event:") {
                    event = Some(e.trim().to_owned());
                } else if let Some(d) = line.strip_prefix("data:") {
                    data.push(d.strip_prefix(' ').unwrap_or(d).to_owned());
                }
            }
            if let Some(e) = event {
                last = Some((
                    e,
                    serde_json::from_str(&data.join("\n")).unwrap_or(Value::Null),
                ));
            }
        }
        let (event, data) = last.unwrap();
        assert_eq!(event, "answer", "the last event was `{event}`: {text}");
        data
    }

    /// `(id, actor, message)` of every commit on main, newest first.
    async fn ledger(&self) -> Vec<(String, Value, String)> {
        let body = self.get("/v1/ledger?limit=500").await;
        body["commits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                (
                    c["id"].as_str().unwrap().to_owned(),
                    c["actor"].clone(),
                    c["message"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }
}

fn cited_claims(answer: &Value) -> Vec<(String, String)> {
    answer["citations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["claim"].as_str().unwrap().to_owned(),
                c["statement"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restart_keeps_knowledge() {
    let dir = tempfile::tempdir().unwrap();

    // ---- Before the restart.
    let (me_before, answer_before, ledger_before) = {
        let s = Server::start(dir.path()).await;
        let me = s.get("/v1/me").await;
        assert_eq!(me["roles"], json!(["admin"]));

        // An ontology through the proposal flow, then an interview that yields a claim.
        s.post(
            "/v1/ontology/proposals",
            json!({ "transcript": "Goal: know our customers.", "slug": "goals" }),
            StatusCode::CREATED,
        )
        .await;
        s.post(
            "/v1/branches/ontology/goals/merge",
            json!({}),
            StatusCode::OK,
        )
        .await;
        s.interview(
            "Acme payment terms",
            STATEMENT,
            extraction(STATEMENT, "net30"),
        )
        .await;

        let answer = s.ask(QUESTION).await;
        assert_eq!(
            cited_claims(&answer)
                .iter()
                .map(|c| c.1.as_str())
                .collect::<Vec<_>>(),
            vec![STATEMENT],
            "{answer}"
        );
        let ledger = s.ledger().await;
        assert!(
            ledger.iter().any(|c| c.2 == "interview reply"),
            "{ledger:?}"
        );
        (me, answer, ledger)
    };
    // The server, runtime, store and registry are all dropped here.
    assert!(dir.path().join("tenants.json").exists());

    // ---- After the restart: new runtime and store on the same directory.
    let s = Server::start(dir.path()).await;

    let me = s.get("/v1/me").await;
    assert_eq!(me["person"], me_before["person"], "same person");
    assert_eq!(me["roles"], me_before["roles"]);
    assert_eq!(me["tenant"], me_before["tenant"]);

    let answer = s.ask(QUESTION).await;
    assert_eq!(
        cited_claims(&answer),
        cited_claims(&answer_before),
        "the same claim is cited after the restart"
    );

    let ledger = s.ledger().await;
    for earlier in &ledger_before {
        assert!(
            ledger.contains(earlier),
            "commit {earlier:?} is missing after the restart: {ledger:?}"
        );
    }

    // A new interview reply still commits, on top of the old history.
    let before = ledger.len();
    s.interview(
        "Acme rebates",
        "Acme gets a 5 percent rebate.",
        extraction("Acme gets a 5 percent rebate.", "5 percent"),
    )
    .await;
    let after = s.ledger().await;
    assert!(after.len() > before, "no new commit after the restart");
    assert!(
        after.iter().filter(|c| c.2 == "interview reply").count()
            > ledger.iter().filter(|c| c.2 == "interview reply").count()
    );
    let answer = s.ask("What rebate does Acme get?").await;
    assert!(
        cited_claims(&answer)
            .iter()
            .any(|c| c.1 == "Acme gets a 5 percent rebate."),
        "{answer}"
    );
}
