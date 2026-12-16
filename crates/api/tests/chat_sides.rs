#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Spec 0231 over HTTP: `POST /v1/threads/{id}/sides`, `POST /v1/threads/{side}/bring-back`,
//! the `sides` rows of a thread's detail, and asking in a side chat as a run (spec 0229).

mod common;

use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Method, StatusCode};
use common::*;
use http_body_util::BodyExt;
use ko_api::{ApiExtras, ApiState, Runs, router_with};
use ko_control::{MemoryMeter, MemoryRegistry};
use ko_kernel::PersonId;
use ko_models::{
    ChatModel, ChatRequest, ChatResponse, ModelError, ModelSet, ProviderInfo, Purpose,
};
use ko_policy::PolicySet;
use ko_store::MemoryStore;
use ko_worker::{FixedModels, MemoryQueue, NoConnectors, Runtime, RuntimeParts};
use serde_json::{Value, json};
use tokio::sync::oneshot;

/// The scripted model of [`World`] behind a layer that can hold a call: the next call of a
/// purpose whose prompt holds a key waits until its sender fires or is dropped.
struct Holding {
    inner: Arc<ko_models::MockChat>,
    holds: Mutex<Vec<(Purpose, String, oneshot::Receiver<()>)>>,
}

fn prompt_of(req: &ChatRequest) -> String {
    let mut p = req.system.clone().unwrap_or_default();
    for m in &req.messages {
        p.push('\n');
        p.push_str(&m.content);
    }
    p
}

#[async_trait::async_trait]
impl ChatModel for Holding {
    fn info(&self) -> ProviderInfo {
        self.inner.info()
    }

    async fn chat(&self, req: ChatRequest) -> Result<ChatResponse, ModelError> {
        let p = prompt_of(&req);
        let held = {
            let mut list = self.holds.lock().unwrap();
            list.iter()
                .position(|(purpose, key, _)| *purpose == req.purpose && p.contains(key))
                .map(|i| list.remove(i).2)
        };
        if let Some(rx) = held {
            let _ = rx.await;
        }
        self.inner.chat(req).await
    }

    async fn chat_pinned(
        &self,
        req: ChatRequest,
        _addrs: &[std::net::SocketAddr],
    ) -> Result<ChatResponse, ModelError> {
        self.chat(req).await
    }
}

struct T {
    w: World,
    model: Arc<Holding>,
    ann: (PersonId, String),
    ben: (PersonId, String),
    cy: (PersonId, String),
}

impl T {
    async fn new() -> T {
        let mut w = World::new();
        let model = Arc::new(Holding {
            inner: w.chat.clone(),
            holds: Mutex::new(Vec::new()),
        });
        w.rt = Runtime::new(RuntimeParts {
            store: Arc::new(MemoryStore::new()),
            registry: Arc::new(MemoryRegistry::new()),
            meter: Arc::new(MemoryMeter::new()),
            models: Arc::new(FixedModels(ModelSet::offline(model.clone()))),
            queue: Arc::new(MemoryQueue::new()),
            policies: PolicySet::default_policies(),
            connectors: Arc::new(NoConnectors),
            actions: ko_skills::ActionRegistry::new(),
            allowed_actions: Default::default(),
            vault: None,
            index: None,
        })
        .with_job_retry(ko_worker::JobRetry {
            base_delay: std::time::Duration::ZERO,
            max_delay: std::time::Duration::ZERO,
            ..ko_worker::JobRetry::default()
        })
        .with_chat_retry(ko_worker::ChatRetry {
            sleeper: Some(Arc::new(|_| Box::pin(async {}))),
            seed: Some(1),
            ..ko_worker::ChatRetry::default()
        });
        w.router = router_with(
            ApiState {
                runtime: w.rt.clone(),
                auth: Arc::new(w.tokens.clone()),
                worker_inline: true,
            },
            ApiExtras {
                runs: Runs::default(),
                ..ApiExtras::default()
            },
        );
        let f = w.tenant("acme").await;
        let ann = w.member(&f, "Ann", None, &["member"]).await;
        let ben = w.member(&f, "Ben", None, &["member"]).await;
        let cy = w.member(&f, "Cy", None, &["member"]).await;
        w.tenant_claim(
            &f,
            f.admin,
            "Acme renews every January.",
            claim("renewal", "January", "Acme renews every January."),
        )
        .await;
        T {
            w,
            model,
            ann,
            ben,
            cy,
        }
    }

    fn hold(&self, purpose: Purpose, key: &str) -> oneshot::Sender<()> {
        let (tx, rx) = oneshot::channel();
        self.model
            .holds
            .lock()
            .unwrap()
            .push((purpose, key.to_owned(), rx));
        tx
    }

    async fn thread(&self, token: &str, title: &str) -> String {
        let r = self
            .w
            .post("/v1/threads", token, json!({ "title": title }))
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
        r.json()["id"].as_str().unwrap().to_owned()
    }

    async fn ask_stream(&self, token: &str, thread: &str, message: &str) -> Sse {
        let response = self
            .w
            .raw(
                Method::POST,
                &format!("/v1/threads/{thread}/ask"),
                Some(token),
                Some(json!({ "message": message })),
                &[],
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        Sse::new(response.into_body())
    }

    /// Asks and reads the run to its end; returns the stored turn.
    async fn ask(&self, token: &str, thread: &str, message: &str) -> Value {
        let events = self.ask_stream(token, thread, message).await.rest().await;
        turn_of(&events)
    }

    async fn ask_status(&self, token: &str, thread: &str, message: &str) -> StatusCode {
        self.w
            .post(
                &format!("/v1/threads/{thread}/ask"),
                token,
                json!({ "message": message }),
            )
            .await
            .status
    }

    async fn detail(&self, token: &str, thread: &str) -> Value {
        let r = self.w.get(&format!("/v1/threads/{thread}"), token).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        r.json()
    }

    async fn open_side(&self, token: &str, thread: &str, turn: &Value) -> Resp {
        self.w
            .post(
                &format!("/v1/threads/{thread}/sides"),
                token,
                json!({ "turn": turn }),
            )
            .await
    }

    async fn side(&self, token: &str, thread: &str, turn: &Value) -> String {
        let r = self.open_side(token, thread, turn).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
        r.json()["id"].as_str().unwrap().to_owned()
    }

    async fn share(&self, owner: &str, thread: &str, with: PersonId, role: &str) -> Resp {
        self.w
            .put(
                &format!("/v1/threads/{thread}/people/{with}"),
                owner,
                json!({ "role": role }),
            )
            .await
    }

    async fn list(&self, token: &str) -> Vec<Value> {
        let r = self.w.get("/v1/threads", token).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        r.json()["threads"].as_array().unwrap().clone()
    }
}

/// An SSE response read event by event.
struct Sse {
    body: Body,
    buf: String,
}

impl Sse {
    fn new(body: Body) -> Self {
        Self {
            body,
            buf: String::new(),
        }
    }

    async fn next(&mut self) -> Option<(String, Value)> {
        loop {
            if let Some(end) = self.buf.find("\n\n") {
                let block: String = self.buf.drain(..end + 2).collect();
                if let Some(e) = parse_sse(&block).into_iter().next() {
                    return Some(e);
                }
                continue;
            }
            let frame = self.body.frame().await?.unwrap();
            if let Ok(data) = frame.into_data() {
                self.buf.push_str(std::str::from_utf8(&data).unwrap());
            }
        }
    }

    async fn until(&mut self, name: &str) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        while let Some(e) = self.next().await {
            let hit = e.0 == name;
            out.push(e);
            if hit {
                return out;
            }
        }
        panic!("the stream closed before `{name}`: {out:?}");
    }

    async fn rest(&mut self) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        while let Some(e) = self.next().await {
            out.push(e);
        }
        out
    }
}

fn turn_of(events: &[(String, Value)]) -> Value {
    events
        .iter()
        .find(|(e, _)| e == "turn")
        .map(|(_, d)| d.clone())
        .unwrap_or_else(|| panic!("no turn in {events:?}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn sides_route_opens_and_lists() {
    let t = T::new().await;
    let (ann, ben) = (t.ann.1.clone(), t.ben.1.clone());
    let parent = t.thread(&ann, "Renewals").await;
    let first = t.ask(&ann, &parent, "When does Acme renew? renews").await;
    let second = t.ask(&ann, &parent, "And again, when? renews").await;

    let r = t.open_side(&ann, &parent, &first["id"]).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let s = r.json();
    let side = s["id"].as_str().unwrap().to_owned();
    assert_eq!(s["role"], "owner");
    assert_eq!(s["title"], "");
    assert_eq!(s["turns"], 0);
    assert_eq!(s["origin_kind"], "side");
    assert_eq!(
        s["origin"],
        json!({
            "kind": "side", "parent": parent, "turn": first["id"], "at_index": 0,
            "parent_title": "Renewals",
        })
    );
    t.ask(&ann, &side, "And the price? renews zzsideone").await;

    // The parent lists its side chats; the thread list leaves them out.
    let pd = t.detail(&ann, &parent).await;
    let sides = pd["sides"].as_array().unwrap();
    assert_eq!(sides.len(), 1);
    assert_eq!(sides[0]["id"], side.as_str());
    assert_eq!(sides[0]["turn"], first["id"]);
    assert_eq!(sides[0]["turns"], 1);
    assert_eq!(sides[0]["running"], false);
    assert!(sides[0]["updated_at"].is_string());
    assert_eq!(pd["turns"].as_array().unwrap().len(), 2);
    let ids: Vec<Value> = t.list(&ann).await.iter().map(|r| r["id"].clone()).collect();
    assert_eq!(ids, vec![json!(parent)]);

    // The side chat reads like a thread, with its origin.
    let sd = t.detail(&ann, &side).await;
    assert_eq!(sd["origin"]["kind"], "side");
    assert_eq!(sd["origin"]["parent"], parent.as_str());
    assert_eq!(sd["role"], "owner");
    assert_eq!(sd["turns"].as_array().unwrap().len(), 1);
    assert_eq!(sd["turns"][0]["from_side"], Value::Null);
    assert_eq!(sd["sides"], json!([]));

    // Sharing the parent shares its side chats.
    let r = t.share(&ann, &parent, t.ben.0, "participant").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let bd = t.detail(&ben, &side).await;
    assert_eq!(bd["role"], "participant");
    assert_eq!(bd["shared"], true);
    let people: Vec<&str> = bd["people"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["role"].as_str().unwrap())
        .collect();
    assert_eq!(people, vec!["owner", "participant"]);
    // Ben opens one too; newest activity first.
    let theirs = t.side(&ben, &parent, &second["id"]).await;
    let rows = t.detail(&ann, &parent).await["sides"].clone();
    assert_eq!(rows[0]["id"], theirs.as_str());
    assert_eq!(rows[1]["id"], side.as_str());
    // A turn missing or unparseable is a 400.
    let r =
        t.w.post(&format!("/v1/threads/{parent}/sides"), &ann, json!({}))
            .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn bring_back_route_returns_turn_with_from_side() {
    let t = T::new().await;
    let (ann, ben) = (t.ann.1.clone(), t.ben.1.clone());
    let parent = t.thread(&ann, "Renewals").await;
    let first = t.ask(&ann, &parent, "When does Acme renew? renews").await;
    let side = t.side(&ann, &parent, &first["id"]).await;
    let r =
        t.w.send(
            Method::PATCH,
            &format!("/v1/threads/{side}"),
            Some(&ann),
            Some(json!({ "title": "Pricing tangent" })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());

    // Nothing to bring back yet.
    let r =
        t.w.post(&format!("/v1/threads/{side}/bring-back"), &ann, json!({}))
            .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.text());
    assert_eq!(r.json()["code"], "nothing_to_bring");
    // A thread that is not a side chat.
    let r =
        t.w.post(&format!("/v1/threads/{parent}/bring-back"), &ann, json!({}))
            .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.text());
    assert_eq!(r.json()["code"], "not_a_side");

    t.ask(&ann, &side, "And the price? renews").await;
    let r =
        t.w.post(&format!("/v1/threads/{side}/bring-back"), &ann, json!({}))
            .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let turn = r.json();
    assert_eq!(turn["index"], 1);
    assert_eq!(turn["message"], "");
    assert_eq!(turn["intent"], "other");
    assert_eq!(
        turn["from_side"],
        json!({ "thread": side, "title": "Pricing tangent" })
    );
    // The summary is sent as the turn's one `noted` frame (it is stored as the outcome).
    let steps = turn["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 1, "{turn}");
    assert_eq!(steps[0]["event"], "noted");
    assert!(
        steps[0]["data"]["text"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty()),
        "{turn}"
    );

    // The parent shows it, with the side chat named, to whoever can read the side chat.
    let pd = t.detail(&ann, &parent).await;
    let turns = pd["turns"].as_array().unwrap();
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[1]["id"], turn["id"]);
    assert_eq!(turns[1]["from_side"], turn["from_side"]);
    assert_eq!(turns[0]["from_side"], Value::Null);
    let r = t.share(&ann, &parent, t.ben.0, "viewer").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let bd = t.detail(&ben, &parent).await;
    assert_eq!(bd["turns"][1]["from_side"]["title"], "Pricing tangent");
    // A viewer of the parent may read but not bring back.
    let r =
        t.w.post(&format!("/v1/threads/{side}/bring-back"), &ben, json!({}))
            .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
    assert_eq!(r.json()["code"], "read_only");

    // Once the side chat is deleted, the turn stays and names no title.
    let r = t.w.delete(&format!("/v1/threads/{side}"), &ann).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text());
    let pd = t.detail(&ann, &parent).await;
    assert_eq!(pd["turns"][1]["from_side"]["title"], Value::Null);
    assert_eq!(pd["sides"], json!([]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn side_share_is_409() {
    let t = T::new().await;
    let ann = t.ann.1.clone();
    let parent = t.thread(&ann, "Renewals").await;
    let first = t.ask(&ann, &parent, "When does Acme renew? renews").await;
    let side = t.side(&ann, &parent, &first["id"]).await;
    for role in ["participant", "viewer"] {
        let r = t.share(&ann, &side, t.ben.0, role).await;
        assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.text());
        assert_eq!(r.json()["code"], "side_follows_parent");
    }
    let r =
        t.w.delete(&format!("/v1/threads/{side}/people/{}", t.ben.0), &ann)
            .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.text());
    assert_eq!(r.json()["code"], "side_follows_parent");
    // Ben still cannot see it.
    let r = t.w.get(&format!("/v1/threads/{side}"), &t.ben.1).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn side_of_unreadable_is_404() {
    let t = T::new().await;
    let (ann, ben) = (t.ann.1.clone(), t.ben.1.clone());
    let parent = t.thread(&ann, "Renewals").await;
    let first = t.ask(&ann, &parent, "When does Acme renew? renews").await;
    let side = t.side(&ann, &parent, &first["id"]).await;
    let in_side = t.ask(&ann, &side, "And the price? renews").await;

    // Ben is not in the parent: neither it nor its side chat exist for him.
    let r = t.open_side(&ben, &parent, &first["id"]).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text());
    let r = t.w.get(&format!("/v1/threads/{side}"), &ben).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r =
        t.w.post(&format!("/v1/threads/{side}/bring-back"), &ben, json!({}))
            .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(
        t.ask_status(&ben, &side, "May I? renews").await,
        StatusCode::NOT_FOUND
    );
    // A side chat of a side chat, or on a turn of another thread, is not found either.
    let r = t.open_side(&ann, &side, &in_side["id"]).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text());
    let other = t.thread(&ann, "Other").await;
    let r = t.open_side(&ann, &other, &first["id"]).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text());
    // A viewer of the parent cannot open one.
    let r = t.share(&ann, &parent, t.cy.0, "viewer").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let r = t.open_side(&t.cy.1, &parent, &first["id"]).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn ask_in_side_streams_as_a_run() {
    let t = T::new().await;
    let (ann, ben) = (t.ann.1.clone(), t.ben.1.clone());
    let parent = t.thread(&ann, "Renewals").await;
    let first = t.ask(&ann, &parent, "When does Acme renew? renews").await;
    let r = t.share(&ann, &parent, t.ben.0, "participant").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let side = t.side(&ann, &parent, &first["id"]).await;

    let release = t.hold(Purpose::Answer, "zzside");
    let mut stream = t
        .ask_stream(&ann, &side, "And the price? renews zzside")
        .await;
    stream.until("ack").await;
    // The run is the asker's, in the side chat: the parent's row says so to her only.
    let pd = t.detail(&ann, &parent).await;
    assert_eq!(pd["sides"][0]["running"], true);
    assert_eq!(pd["running"], false);
    assert_eq!(t.detail(&ann, &side).await["running"], true);
    assert_eq!(t.detail(&ben, &parent).await["sides"][0]["running"], false);
    let r = t.w.get("/v1/runs", &ann).await;
    let working: Vec<Value> = r.json()["runs"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["state"] == "working")
        .cloned()
        .collect();
    assert_eq!(working.len(), 1);
    assert_eq!(working[0]["thread"], side.as_str());
    assert_eq!(working[0]["message"], "And the price? renews zzside");
    // One run per person per thread.
    assert_eq!(
        t.ask_status(&ann, &side, "Again? renews").await,
        StatusCode::CONFLICT
    );
    // Leaving does not stop it: following it again reaches the end.
    drop(stream);
    let _ = release.send(());
    let r =
        t.w.raw(
            Method::GET,
            &format!("/v1/threads/{side}/run"),
            Some(&ann),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status(), StatusCode::OK);
    let events = Sse::new(r.into_body()).rest().await;
    let turn = turn_of(&events);
    let sd = t.detail(&ann, &side).await;
    assert_eq!(sd["turns"][0]["id"], turn["id"]);
    assert_eq!(sd["running"], false);
    assert_eq!(t.detail(&ann, &parent).await["sides"][0]["running"], false);
    assert_eq!(t.detail(&ann, &parent).await["sides"][0]["turns"], 1);
}

/// A viewer of the parent may not put a file in one of its side chats (a side keeps no people
/// of its own, so the files crate reads the parent's viewers); a participant may.
#[tokio::test]
async fn parent_viewer_cannot_place_a_file_in_a_side() {
    let w = World::with_options(WorldOptions {
        vault: true,
        ..WorldOptions::default()
    });
    let acme = w.tenant("acme").await;
    let (_, ann) = w.member(&acme, "Ann", None, &["member"]).await;
    let (ben_id, ben) = w.member(&acme, "Ben", None, &["member"]).await;
    let (cy_id, cy) = w.member(&acme, "Cy", None, &["member"]).await;
    let r = w
        .post("/v1/threads", &ann, json!({ "title": "Renewals" }))
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let parent = r.json()["id"].as_str().unwrap().to_owned();
    let r = w
        .post(
            &format!("/v1/threads/{parent}/ask"),
            &ann,
            json!({ "message": "When does Acme renew?" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let d = w.get(&format!("/v1/threads/{parent}"), &ann).await.json();
    let turn = d["turns"][0]["id"].clone();
    let r = w
        .post(
            &format!("/v1/threads/{parent}/sides"),
            &ann,
            json!({ "turn": turn }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let side = r.json()["id"].as_str().unwrap().to_owned();
    for (id, role) in [(ben_id, "viewer"), (cy_id, "participant")] {
        let r = w
            .put(
                &format!("/v1/threads/{parent}/people/{id}"),
                &ann,
                json!({ "role": role }),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    }
    let upload = |name: &str| {
        let boundary = "ko-side-files";
        let mut body = Vec::new();
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"placement\"\r\n\r\nthread:{side}\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: text/markdown\r\n\r\nNotes.\r\n--{boundary}--\r\n"
            )
            .as_bytes(),
        );
        (format!("multipart/form-data; boundary={boundary}"), body)
    };
    let (ct, body) = upload("viewer.md");
    let r = w.post_bytes("/v1/files", &ben, &ct, body).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
    let (ct, body) = upload("participant.md");
    let r = w.post_bytes("/v1/files", &cy, &ct, body).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
}
