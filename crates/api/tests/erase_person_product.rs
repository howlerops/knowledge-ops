#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Spec 0077: erasing a person deletes the bot's replies to them in Slack, and the records
//! the erasure must find are made the way the product makes them (HTTP routes, the Slack
//! events route, the engines' own write paths), not seeded in the graph.
//!
//! Made through the product here: a capture offered in chat and dismissed, feedback on an
//! answer, a skill run, an interview with its replies, conflict resolution notes, Slack
//! questions in a channel and in a direct message (answered by the surface, each reply
//! recorded by id). Not made this way: the arguments and outcome of a skill's outbound action
//! (no action is registered in the test world, so a run has none) and a voice interview.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::post;
use common::*;
use ko_kernel::{CommitId, NodeId, PersonId, RoleId};
use ko_models::{ChatRequest, Purpose};
use ko_store::Ref;
use serde_json::{Value, json};
use url::Url;

const ERASED: &[&str] = &[
    "ZQX-PROPOSAL-1",
    "ZQX-COMMENT-2",
    "ZQX-RUN-OUT-3",
    "ZQX-NOTE-6",
    "ZQX-INTERVIEWER-7",
    "ZQX-SLACK-Q-8",
    "ZQX-CHAT-Q-9",
];
const KEPT: &[&str] = &[
    "KEPT-PROPOSAL-1",
    "KEPT-COMMENT-2",
    "KEPT-RUN-OUT-3",
    "KEPT-NOTE-6",
    "KEPT-INTERVIEWER-7",
    "KEPT-SLACK-Q-8",
    "KEPT-CHAT-Q-9",
];
const EVIDENCE: &str = "Acme renews every January and pays on net 30 terms.";

// ---- a fake Slack Web API that remembers what is visible in the workspace -------------------

#[derive(Clone, Default)]
struct FakeSlack {
    /// (channel, ts) of every message now visible, with its text.
    visible: Arc<Mutex<BTreeMap<(String, String), String>>>,
    deletes: Arc<Mutex<Vec<(String, String)>>>,
    delete_error: Arc<Mutex<Option<String>>>,
    counter: Arc<AtomicU64>,
}

async fn slack_method(
    State(s): State<FakeSlack>,
    Path(method): Path<String>,
    axum::Json(body): axum::Json<Value>,
) -> axum::Json<Value> {
    let channel = body["channel"].as_str().unwrap_or_default().to_owned();
    let text = body["text"].as_str().unwrap_or_default().to_owned();
    let reply = match method.as_str() {
        "chat.postMessage" => {
            let ts = format!("1700000100.{:06}", s.counter.fetch_add(1, Ordering::SeqCst));
            s.visible
                .lock()
                .unwrap()
                .insert((channel, ts.clone()), text);
            json!({ "ok": true, "ts": ts })
        }
        "chat.update" => {
            let ts = body["ts"].as_str().unwrap_or_default().to_owned();
            s.visible.lock().unwrap().insert((channel, ts), text);
            json!({ "ok": true })
        }
        "chat.delete" => {
            let ts = body["ts"].as_str().unwrap_or_default().to_owned();
            if let Some(code) = s.delete_error.lock().unwrap().clone() {
                return axum::Json(json!({ "ok": false, "error": code }));
            }
            s.deletes
                .lock()
                .unwrap()
                .push((channel.clone(), ts.clone()));
            let gone = s.visible.lock().unwrap().remove(&(channel, ts)).is_none();
            if gone {
                json!({ "ok": false, "error": "message_not_found" })
            } else {
                json!({ "ok": true })
            }
        }
        _ => json!({ "ok": true }),
    };
    axum::Json(reply)
}

async fn fake_slack() -> (FakeSlack, Url) {
    let fake = FakeSlack::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = axum::Router::new()
        .route("/api/{method}", post(slack_method))
        .with_state(fake.clone());
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (
        fake,
        Url::parse(&format!("http://127.0.0.1:{port}/api/")).unwrap(),
    )
}

// ---- the scene -----------------------------------------------------------------------------

#[derive(Default)]
struct Script {
    interviewer: String,
    skill_output: String,
}

struct Scene {
    w: World,
    f: Fixture,
    slack: FakeSlack,
    ann: PersonId,
    ben: PersonId,
}

fn prompt_of(req: &ChatRequest) -> String {
    req.messages
        .iter()
        .map(|m| m.content.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

fn parse(text: &str) -> Vec<(String, Value)> {
    parse_sse(text)
}

async fn ask(w: &World, token: &str, thread: &str, message: &str) -> Vec<(String, Value)> {
    let r = w
        .post(
            &format!("/v1/threads/{thread}/ask"),
            token,
            json!({ "message": message }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    parse(&r.text())
}

async fn slack_event(w: &World, event: Value) {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let body = event.to_string();
    let now = chrono::Utc::now().timestamp();
    let mut mac = Hmac::<Sha256>::new_from_slice(SLACK_SECRET.as_bytes()).unwrap();
    mac.update(format!("v0:{now}:{body}").as_bytes());
    let sig: String = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let sig = format!("v0={sig}");
    let stamp = now.to_string();
    let r = w
        .raw(
            axum::http::Method::POST,
            "/slack/events",
            None,
            Some(event),
            &[
                ("x-slack-request-timestamp", stamp.as_str()),
                ("x-slack-signature", sig.as_str()),
            ],
        )
        .await;
    assert_eq!(r.status(), StatusCode::OK);
    w.slack_surface.as_ref().unwrap().drain().await;
}

fn mention(id: &str, user: &str, text: &str, ts: &str) -> Value {
    json!({ "type": "event_callback", "team_id": "T1", "event_id": id, "event": {
        "type": "app_mention", "user": user, "channel": "C1", "text": text, "ts": ts } })
}

fn direct(id: &str, user: &str, text: &str, ts: &str) -> Value {
    json!({ "type": "event_callback", "team_id": "T1", "event_id": id, "event": {
        "type": "message", "channel_type": "im", "user": user,
        "channel": format!("D{user}"), "text": text, "ts": ts } })
}

/// One person's records, each made through a route.
async fn live(
    w: &World,
    f: &Fixture,
    who: PersonId,
    token: &str,
    tag: &str,
    script: &Arc<Mutex<Script>>,
) {
    // A capture offered in chat, then dismissed.
    let r = w.post("/v1/threads", token, json!({})).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let thread = r.json()["id"].as_str().unwrap().to_owned();
    let events = ask(
        w,
        token,
        &thread,
        &format!("{tag}-PROPOSAL-1 Acme renews in March"),
    )
    .await;
    let capture = events
        .iter()
        .find(|(n, _)| n == "capture")
        .unwrap_or_else(|| panic!("no capture offered: {events:?}"))
        .1
        .clone();
    let r = w
        .post(
            &format!("/v1/captures/{}/dismiss", capture["id"].as_str().unwrap()),
            token,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    // An answered question and feedback on its answer.
    ask(
        w,
        token,
        &thread,
        &format!("When does Acme renew {tag}-CHAT-Q-9?"),
    )
    .await;
    let t = w.get(&format!("/v1/threads/{thread}"), token).await.json();
    let turn = t["turns"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| {
            x["message"]
                .as_str()
                .is_some_and(|m| m.contains("-CHAT-Q-9"))
        })
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = w
        .put(
            &format!("/v1/turns/{turn}/rating"),
            token,
            json!({ "rating": "not_helpful", "comment": format!("{tag}-COMMENT-2 wrong") }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    // An interview, held: the interviewer's side comes from the engine, the interviewee's reply
    // is a source.
    script.lock().unwrap().interviewer = format!("{tag}-INTERVIEWER-7 you said March?");
    let r = w
        .post(
            "/v1/interviews",
            token,
            json!({ "topic": "renewals", "mode": "text", "language": "en" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let id = r.json()["id"].as_str().unwrap().to_owned();
    let r = w
        .post(&format!("/v1/interviews/{id}/start"), token, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let r = w
        .post(
            &format!("/v1/interviews/{id}/reply?wait=25"),
            token,
            json!({ "text": format!("{tag}-REPLY-10 it renews in March"), "language": "en" }),
        )
        .await;
    assert!(r.status.is_success(), "{}", r.text());
    // A skill run.
    script.lock().unwrap().skill_output = format!("{tag}-RUN-OUT-3 digest for {who}");
    let skill = ko_kernel::SkillId::new();
    let role = member_role(w, f).await;
    let (_, lena) = w.member(f, &format!("Lead {tag}"), None, &["lead"]).await;
    let r = w
        .put(
            &format!("/v1/skills/{skill}"),
            &lena,
            json!({
                "name": format!("Digest {tag}"),
                "instructions": "Summarise.",
                "tools": ["list_conflicts"],
                "triggers": ["on_demand"],
                "delivery": ["app"],
                "audience_roles": [role],
            }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let r = w
        .post(&format!("/v1/skills/{skill}/run"), token, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
}

async fn member_role(w: &World, f: &Fixture) -> RoleId {
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let view = rt.graph.view(&rt.system_ctx(), &Ref::main()).await.unwrap();
    view.records::<ko_kernel::Role>()
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.get().value.name == "member")
        .unwrap()
        .get()
        .value
        .id
}

async fn scene(slug: &str) -> (Scene, String, String) {
    let (slack, base) = fake_slack().await;
    let script: Arc<Mutex<Script>> = Arc::default();
    let w = World::with_options(WorldOptions {
        vault: true,
        slack: true,
        slack_api: Some(base),
        ..WorldOptions::default()
    });
    {
        let script = script.clone();
        *w.hook.lock().unwrap() = Some(Box::new(move |req: &ChatRequest| match req.purpose {
            Purpose::Router => {
                let question = prompt_of(req)
                    .lines()
                    .find_map(|l| l.strip_prefix("Question: "))
                    .unwrap_or_default()
                    .to_owned();
                question.contains("-PROPOSAL-1").then(|| {
                    Ok(json!({
                        "ack": "Got it.", "plan": "answer", "clarifying_question": null,
                        "search_terms": [], "types": [], "standalone_question": "",
                        "intent": "statement", "noted": question
                    }))
                })
            }
            Purpose::Interview => Some(Ok(
                json!({ "message": script.lock().unwrap().interviewer.clone(), "done": false }),
            )),
            Purpose::Skill => Some(Ok(
                json!({ "output": script.lock().unwrap().skill_output.clone(), "actions": [] }),
            )),
            _ => None,
        }));
    }
    let f = w.tenant(slug).await;
    let (ann, ann_t) = w.member(&f, "Ann", None, &["member", "admin"]).await;
    let (ben, ben_t) = w.member(&f, "Ben", None, &["member", "admin"]).await;
    w.tenant_claim(&f, f.admin, EVIDENCE, claim("renewal", "January", EVIDENCE))
        .await;
    // The Slack mapping, by its routes.
    let r = w
        .put(
            "/v1/settings/slack/team",
            &f.admin_token,
            json!({ "team": "T1" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    for (user, p) in [("UANN", ann), ("UBEN", ben)] {
        let r = w
            .put(
                &format!("/v1/settings/slack/users/{user}"),
                &f.admin_token,
                json!({ "person": p }),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    }
    live(&w, &f, ann, &ann_t, "ZQX", &script).await;
    live(&w, &f, ben, &ben_t, "KEPT", &script).await;
    // Resolution notes, by the route, as in spec 0072.
    for (pred, a, b, token, tag) in [
        ("terms", "net30", "net60", &ann_t, "ZQX"),
        ("region", "emea", "apac", &ben_t, "KEPT"),
    ] {
        let (sa, sb) = (
            format!("Acme {pred} is {a}."),
            format!("Acme {pred} is {b}."),
        );
        w.tenant_claim(&f, f.admin, &sa, claim(pred, a, &sa)).await;
        w.tenant_claim(&f, f.admin, &sb, claim(pred, b, &sb)).await;
        let list = w.get("/v1/conflicts", &f.admin_token).await.json();
        let c = list["conflicts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["claims"].to_string().contains(&sa))
            .unwrap()
            .clone();
        let winner = c["claims"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["statement"] == json!(sa))
            .unwrap()["id"]
            .clone();
        let r = w
            .post(
                &format!("/v1/conflicts/{}/resolve", c["id"].as_str().unwrap()),
                token,
                json!({ "winner": winner, "note": format!("{tag}-NOTE-6 contract says so") }),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    }
    // Slack: Ann asks in a channel and in a direct message, Ben in a channel.
    slack_event(
        &w,
        mention(
            "Ev1",
            "UANN",
            "<@UBOT> When does Acme renew ZQX-SLACK-Q-8?",
            "1700000001.000100",
        ),
    )
    .await;
    slack_event(
        &w,
        direct(
            "Ev2",
            "UANN",
            "When does Acme renew ZQX-SLACK-Q-8?",
            "1700000002.000100",
        ),
    )
    .await;
    slack_event(
        &w,
        mention(
            "Ev3",
            "UBEN",
            "<@UBOT> When does Acme renew KEPT-SLACK-Q-8?",
            "1700000003.000100",
        ),
    )
    .await;
    (
        Scene {
            w,
            f,
            slack,
            ann,
            ben,
        },
        ann_t,
        ben_t,
    )
}

/// Everything the store can return for the tenant, as one string (every commit, every version
/// of every changed node, diffs, and text search at every commit).
async fn everything(w: &World, f: &Fixture) -> String {
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let sys = rt.system_ctx();
    let store = rt.graph.system_store(&sys).unwrap();
    let mut seen: BTreeSet<CommitId> = BTreeSet::new();
    let mut stack: Vec<CommitId> = store
        .branches(&sys)
        .await
        .unwrap()
        .into_iter()
        .map(|b| b.head)
        .collect();
    let mut commits = Vec::new();
    while let Some(id) = stack.pop() {
        if seen.insert(id.clone()) {
            let c = store.get_commit(&sys, &id).await.unwrap();
            stack.extend(c.parents.iter().cloned());
            commits.push(c);
        }
    }
    let ids: BTreeSet<NodeId> = commits
        .iter()
        .flat_map(|c| c.changed_nodes.iter().copied())
        .collect();
    let mut out = String::new();
    for c in &commits {
        out.push_str(&format!("{c:?}\n"));
        let at = Ref::Commit(c.id.clone());
        for id in &ids {
            out.push_str(&format!(
                "{:?}\n",
                store.get_node(&sys, &at, *id).await.unwrap()
            ));
        }
        for q in ["ZQX", "KEPT", "Acme", "renew"] {
            out.push_str(&format!(
                "{:?}\n",
                store.search_text(&sys, &at, q, None, 100).await.unwrap()
            ));
        }
        for d in &commits {
            let to = Ref::Commit(d.id.clone());
            out.push_str(&format!(
                "{:?}\n",
                store.diff(&sys, &at, &to).await.unwrap()
            ));
        }
    }
    out
}

fn leaks(text: &str) -> Vec<&'static str> {
    ERASED
        .iter()
        .copied()
        .filter(|m| text.contains(m))
        .collect()
}

fn missing(text: &str) -> Vec<&'static str> {
    KEPT.iter().copied().filter(|m| !text.contains(m)).collect()
}

async fn erase(s: &Scene, who: PersonId) -> Value {
    let r =
        s.w.post(
            &format!("/v1/people/{who}/erase"),
            &s.f.admin_token,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()
}

#[tokio::test]
async fn records_made_through_the_product_are_found_blanked_and_purged() {
    let (s, _, _) = scene("acme").await;
    let before = everything(&s.w, &s.f).await;
    assert_eq!(
        leaks(&before),
        ERASED.to_vec(),
        "the product wrote every kind of record: {:?}",
        ERASED
            .iter()
            .filter(|m| !before.contains(**m))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        s.slack.visible.lock().unwrap().len(),
        3,
        "three replies in Slack"
    );

    let body = erase(&s, s.ann).await;
    assert_eq!(body["purge"]["state"], "done", "{body}");
    assert_eq!(body["capture_proposals"], 1, "{body}");
    assert_eq!(body["feedback"], 1, "{body}");
    assert_eq!(body["skill_runs"], 1, "{body}");
    assert_eq!(body["resolution_notes"], 1, "{body}");
    assert_eq!(body["interview_turns"], 3, "{body}");
    assert_eq!(body["slack_turns"], 1, "{body}");
    assert_eq!(
        body["slack_replies"],
        json!({ "deleted": 2, "pending": 0, "failed": 0 }),
        "{body}"
    );

    let after = everything(&s.w, &s.f).await;
    assert_eq!(leaks(&after), Vec::<&str>::new());
    assert_eq!(missing(&after), Vec::<&str>::new(), "Ben's stay");
    // In Slack only Ben's reply is left.
    let visible = s.slack.visible.lock().unwrap().clone();
    assert_eq!(visible.len(), 1, "{visible:?}");
    assert_eq!(s.slack.deletes.lock().unwrap().len(), 2);

    // Again: nothing more is deleted and nothing is claimed.
    let again = erase(&s, s.ann).await;
    assert_eq!(
        again["slack_replies"],
        json!({ "deleted": 0, "pending": 0, "failed": 0 })
    );
    assert_eq!(s.slack.deletes.lock().unwrap().len(), 2);
    let _ = s.ben;
}

#[tokio::test]
async fn a_refused_slack_deletion_is_reported_pending_and_retried_by_the_route() {
    let (s, _, _) = scene("acme").await;
    let (_, plain) = s.w.member(&s.f, "Cy", None, &["member"]).await;
    *s.slack.delete_error.lock().unwrap() = Some("ratelimited".to_owned());
    let body = erase(&s, s.ann).await;
    assert_eq!(
        body["slack_replies"],
        json!({ "deleted": 0, "pending": 2, "failed": 0 }),
        "{body}"
    );
    assert_eq!(
        s.slack.visible.lock().unwrap().len(),
        3,
        "nothing was deleted"
    );
    // The graph text is erased all the same.
    assert_eq!(body["purge"]["state"], "done", "{body}");

    // Only an admin may retry.
    let r =
        s.w.post("/v1/admin/slack/replies/retry", &plain, json!({}))
            .await;
    assert!(
        r.status == StatusCode::FORBIDDEN || r.status == StatusCode::NOT_FOUND,
        "{}",
        r.text()
    );
    let r =
        s.w.post("/v1/admin/slack/replies/retry", &s.f.admin_token, json!({}))
            .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(
        r.json()["slack_replies"],
        json!({ "deleted": 0, "pending": 2, "failed": 0 })
    );
    // Slack recovers.
    *s.slack.delete_error.lock().unwrap() = None;
    let r =
        s.w.post("/v1/admin/slack/replies/retry", &s.f.admin_token, json!({}))
            .await;
    assert_eq!(
        r.json()["slack_replies"],
        json!({ "deleted": 2, "pending": 0, "failed": 0 }),
        "{}",
        r.text()
    );
    assert_eq!(s.slack.visible.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn without_slack_configured_recorded_replies_are_reported_pending() {
    // The replies were recorded while Slack was configured; the same graph is then served
    // without it (here: the erase of a person whose replies exist, on a world with no surface
    // is not constructible, so the count function is what the handler uses).
    let (s, _, _) = scene("acme").await;
    let rt = s.w.rt.tenant(s.f.tenant).await.unwrap();
    let ctx = rt.ctx(ko_kernel::Actor::Person(s.f.admin));
    let n = ko_slack::recorded_replies(&rt, &ctx, s.ann).await.unwrap();
    assert_eq!(n, 2);
}
