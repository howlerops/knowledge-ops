#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Spec 0069: erasing a person also blanks the text they wrote themselves, their Slack
//! conversation turns and their chat turns, and the purge removes it from every stored version.

mod common;

use std::collections::BTreeSet;

use axum::http::StatusCode;
use chrono::Utc;
use common::*;
use ko_answer::PriorTurn;
use ko_kernel::{CommitId, NodeId, PersonId};
use ko_store::Ref;
use serde_json::{Value, json};

const SLACK_Q: &str = "what is the payroll cut ZQX-SLACK-Q-1";
const SLACK_A: &str = "payroll closes on the 5th ZQX-SLACK-A-2";
const CHAT_Q: &str = "When does Acme renew ZQX-CHAT-Q-3?";
const TITLE: &str = "Renewal plans ZQX-TITLE-4";
const MEMORY: &str = "I am the renewals lead ZQX-MEMORY-5";
const EVIDENCE: &str = "Acme renews every January ZQX-EVIDENCE-6.";
const KEPT_SLACK_Q: &str = "who approves expenses KEPT-SLACK-Q-7";
const KEPT_SLACK_A: &str = "the CFO approves KEPT-SLACK-A-8";
const KEPT_CHAT_Q: &str = "And what does Acme pay KEPT-CHAT-Q-9?";
const KEPT_MEMORY: &str = "Ben likes short answers KEPT-MEMORY-10";

/// Words the erased person typed. None may be readable anywhere after the purge.
const ERASED: &[&str] = &[
    "ZQX-SLACK-Q-1",
    "ZQX-SLACK-A-2",
    "ZQX-CHAT-Q-3",
    "ZQX-TITLE-4",
    "ZQX-MEMORY-5",
];

fn world() -> World {
    World::with_options(WorldOptions {
        vault: true,
        ..WorldOptions::default()
    })
}

struct Scene {
    w: World,
    f: Fixture,
    ann: PersonId,
    ben: PersonId,
    ann_t: String,
    ben_t: String,
    thread: String,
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
    parse_sse(&r.text())
}

async fn slack(w: &World, f: &Fixture, who: PersonId, ts: &str, q: &str, a: &str) {
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    ko_slack::keep_exchange(
        &rt,
        "C-ERASE",
        ts,
        who,
        PriorTurn {
            question: q.to_owned(),
            answer: a.to_owned(),
        },
        Vec::new(),
        Utc::now(),
    )
    .await;
}

/// A tenant with Ann (erased later) and Ben; one shared chat thread with a turn from each, a
/// memory each, and a Slack thread both asked in.
async fn scene(w: World, slug: &str) -> Scene {
    let f = w.tenant(slug).await;
    let (ann, ann_t) = w.member(&f, "Ann", None, &["member"]).await;
    let (ben, ben_t) = w.member(&f, "Ben", None, &["member"]).await;
    w.tenant_claim(&f, f.admin, EVIDENCE, claim("renewal", "January", EVIDENCE))
        .await;
    let r = w
        .post("/v1/threads", &ann_t, json!({ "title": TITLE }))
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let thread = r.json()["id"].as_str().unwrap().to_owned();
    let r = w
        .put(
            &format!("/v1/threads/{thread}/people/{ben}"),
            &ben_t_owner(&ann_t),
            json!({ "role": "participant" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    ask(&w, &ann_t, &thread, CHAT_Q).await;
    ask(&w, &ben_t, &thread, KEPT_CHAT_Q).await;
    for (token, text) in [(&ann_t, MEMORY), (&ben_t, KEPT_MEMORY)] {
        let r = w.post("/v1/memory", token, json!({ "text": text })).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    }
    slack(&w, &f, ann, "1700.01", SLACK_Q, SLACK_A).await;
    slack(&w, &f, ben, "1700.01", KEPT_SLACK_Q, KEPT_SLACK_A).await;
    Scene {
        w,
        f,
        ann,
        ben,
        ann_t,
        ben_t,
        thread,
    }
}

/// The token of the thread's owner (Ann owns it).
fn ben_t_owner(ann_t: &str) -> String {
    ann_t.to_owned()
}

/// Everything the store can return for the tenant, as one string: every commit reachable from
/// any branch, every version of every node changed in any commit as read at every commit, the
/// pairwise diffs, and text search at every commit.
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
        for q in ["ZQX", "KEPT", "payroll", "Acme", "renew"] {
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
async fn erasing_a_person_blanks_their_slack_turns_and_the_purge_removes_them_from_history() {
    let s = scene(world(), "acme").await;
    let before = everything(&s.w, &s.f).await;
    assert_eq!(leaks(&before).len(), ERASED.len(), "the scene wrote them");

    let body = erase(&s, s.ann).await;
    assert_eq!(body["slack_turns"], 1, "{body}");
    assert_eq!(body["purge"]["state"], "done", "{body}");

    let after = everything(&s.w, &s.f).await;
    assert_eq!(leaks(&after), Vec::<&str>::new());
    // Ben's turn in the same Slack thread stays, and the thread is still there.
    assert!(after.contains("KEPT-SLACK-Q-7") && after.contains("KEPT-SLACK-A-8"));
    let rt = s.w.rt.tenant(s.f.tenant).await.unwrap();
    let sys = rt.system_ctx();
    let view = rt.graph.view(&sys, &Ref::main()).await.unwrap();
    let nodes = view
        .nodes_of_type(&ko_kernel::TypeName::new("SlackConversation"))
        .await
        .unwrap();
    assert_eq!(nodes.len(), 1);
    let turns = nodes[0].props["turns"].as_array().unwrap();
    assert_eq!(turns.len(), 2);
    let blank: Vec<&Value> = turns
        .iter()
        .filter(|t| t["question"] == "[erased]")
        .collect();
    assert_eq!(blank.len(), 1);
    assert_eq!(blank[0]["answer"], "[erased]");
    assert_eq!(blank[0]["asker"], json!(s.ann));

    // The erasure is listed as a person erasure and is done.
    let list = s.w.get("/v1/admin/erasures", &s.f.admin_token).await.json();
    assert!(
        list["erasures"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["purge"]["state"] == "done"),
        "{list}"
    );

    // A second erasure blanks nothing more.
    let again = erase(&s, s.ann).await;
    assert_eq!(again["slack_turns"], 0);
    assert_eq!(again["chat_turns"], 0);
}

#[tokio::test]
async fn erasing_a_person_blanks_their_chat_turns_and_leaves_other_peoples() {
    let s = scene(world(), "acme").await;
    // Before: her answered turn quotes the evidence, so the later absence means something.
    let first =
        s.w.get(&format!("/v1/threads/{}", s.thread), &s.ann_t)
            .await;
    assert!(first.text().contains("ZQX-EVIDENCE-6"), "{}", first.text());
    erase(&s, s.ann).await;

    // Ben (still in the thread) reads it: his turn as it was, Ann's blanked, her title blank.
    let r =
        s.w.get(&format!("/v1/threads/{}", s.thread), &s.ben_t)
            .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let thread = r.json();
    let text = thread.to_string();
    assert!(!text.contains("ZQX"), "{text}");
    assert!(text.contains("KEPT-CHAT-Q-9"), "{text}");
    assert_eq!(thread["title"], "[erased]");
    let turns = thread["turns"].as_array().unwrap();
    assert_eq!(turns.len(), 2);
    let ann_turn = turns
        .iter()
        .find(|t| t["asker"] == json!(s.ann))
        .expect("her turn stays, blanked");
    assert_eq!(ann_turn["message"], "[erased]", "{ann_turn}");
    let ben_turn = turns.iter().find(|t| t["asker"] == json!(s.ben)).unwrap();
    assert_eq!(ben_turn["message"], KEPT_CHAT_Q);

    // Memories: hers are gone, his stay.
    // Spec 0196: Ann is refused on every request now, reads included, so her memories are
    // not read as her; the history check below is what shows they are gone.
    let mine = s.w.get("/v1/memory", &s.ann_t).await;
    // The erase revoked her token, so it no longer authenticates at all.
    assert_eq!(mine.status, StatusCode::UNAUTHORIZED, "{}", mine.text());
    let his = s.w.get("/v1/memory", &s.ben_t).await.json();
    assert!(his.to_string().contains("KEPT-MEMORY-10"), "{his}");

    // Her answer's quoted evidence is gone from her turn at every stored version; the claim
    // itself is not hers and stays.
    let rt = s.w.rt.tenant(s.f.tenant).await.unwrap();
    let sys = rt.system_ctx();
    let store = rt.graph.system_store(&sys).unwrap();
    let view = rt.graph.view(&sys, &Ref::main()).await.unwrap();
    let mut ann_turn_ids: BTreeSet<NodeId> = BTreeSet::new();
    for n in view
        .nodes_of_type(&ko_kernel::TypeName::new("Turn"))
        .await
        .unwrap()
    {
        if n.props["asker"] == json!(s.ann) {
            ann_turn_ids.insert(n.id);
        }
    }
    assert_eq!(ann_turn_ids.len(), 1);
    let mut checked = 0;
    for c in store.log(&sys, &Ref::main(), 100_000).await.unwrap() {
        let at = Ref::Commit(c.id.clone());
        for id in &ann_turn_ids {
            if let Some(n) = store.get_node(&sys, &at, *id).await.unwrap() {
                let text = serde_json::to_string(&n).unwrap();
                assert!(!text.contains("ZQX-EVIDENCE-6"), "{text}");
                assert!(!text.contains("ZQX-CHAT-Q-3"), "{text}");
                checked += 1;
            }
        }
    }
    assert!(checked > 0);
    assert!(
        s.w.history_contains(&s.f, "ZQX-EVIDENCE-6").await,
        "the claim is company knowledge and stays"
    );
    assert_eq!(leaks(&everything(&s.w, &s.f).await), Vec::<&str>::new());
}

#[tokio::test]
async fn the_erase_response_counts_what_was_blanked() {
    let s = scene(world(), "acme").await;
    // Ann asks once more in the shared thread and once in Slack: two and two.
    ask(&s.w, &s.ann_t, &s.thread, "And a second one ZQX-CHAT-Q-3?").await;
    slack(
        &s.w,
        &s.f,
        s.ann,
        "1700.01",
        "again ZQX-SLACK-Q-1",
        "ok ZQX-SLACK-A-2",
    )
    .await;
    let before = s.w.get("/v1/admin/erasures", &s.f.admin_token).await.json();
    assert_eq!(before["erasures"], json!([]));

    let body = erase(&s, s.ann).await;
    assert_eq!(body["slack_turns"], 2, "{body}");
    assert_eq!(body["chat_turns"], 2, "{body}");
    // The rest of the response is as before.
    for key in [
        "person",
        "sources_erased",
        "already_erased",
        "retracted_claims",
        "purge",
        "purge_days",
    ] {
        assert!(body.get(key).is_some(), "{key} missing in {body}");
    }
    assert_eq!(body["purge"]["state"], "done");

    // Ben has asked as much and nothing of his is counted.
    let ben = erase(&s, s.ben).await;
    assert_eq!(ben["slack_turns"], 1, "{ben}");
    assert_eq!(ben["chat_turns"], 1, "{ben}");

    // Ben's token was revoked with his erase: he can do nothing now.
    let r =
        s.w.post(&format!("/v1/people/{}/erase", s.ann), &s.ben_t, json!({}))
            .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text());
}

#[tokio::test]
async fn another_tenants_slack_and_chat_records_are_untouched() {
    let s = scene(world(), "acme").await;
    // The rival tenant has the same kind of records, with the same words.
    let f2 = s.w.tenant("rival").await;
    let (bo, bo_t) = s.w.member(&f2, "Bo", None, &["member"]).await;
    s.w.tenant_claim(
        &f2,
        f2.admin,
        EVIDENCE,
        claim("renewal", "January", EVIDENCE),
    )
    .await;
    let r =
        s.w.post("/v1/threads", &bo_t, json!({ "title": TITLE }))
            .await;
    let thread2 = r.json()["id"].as_str().unwrap().to_owned();
    ask(&s.w, &bo_t, &thread2, CHAT_Q).await;
    let r =
        s.w.post("/v1/memory", &bo_t, json!({ "text": MEMORY }))
            .await;
    assert_eq!(r.status, StatusCode::CREATED);
    slack(&s.w, &f2, bo, "1700.01", SLACK_Q, SLACK_A).await;

    let rival_before = everything(&s.w, &f2).await;
    erase(&s, s.ann).await;
    // Acme's admin cannot erase the rival's person: unknown here.
    let r =
        s.w.post(
            &format!("/v1/people/{bo}/erase"),
            &s.f.admin_token,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text());

    let rival_after = everything(&s.w, &f2).await;
    assert_eq!(leaks(&rival_after).len(), ERASED.len(), "still all there");
    assert_eq!(
        rival_before.matches("ZQX-SLACK-Q-1").count() > 0,
        rival_after.matches("ZQX-SLACK-Q-1").count() > 0
    );
    let r = s.w.get(&format!("/v1/threads/{thread2}"), &bo_t).await;
    assert!(r.text().contains("ZQX-CHAT-Q-3"), "{}", r.text());
    assert!(r.text().contains("ZQX-TITLE-4"));
    let mem = s.w.get("/v1/memory", &bo_t).await.text();
    assert!(mem.contains("ZQX-MEMORY-5"), "{mem}");
}
