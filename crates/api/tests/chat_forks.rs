#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Spec 0227 over HTTP: `POST /v1/threads/{id}/fork`, and where a thread came from and what
//! was made from it in the thread detail and list.

mod common;

use axum::http::{Method, StatusCode};
use common::*;
use ko_kernel::PersonId;
use serde_json::{Value, json};

const BAD_ID: &str = "00000000-0000-7000-8000-000000000000";
const BOUNDARY: &str = "----ko-fork-boundary";
const TERMS: &[u8] = b"Payment terms are net 45 days for Acme.\n\nRenewals happen in January.\n";

async fn setup() -> (World, Fixture, (PersonId, String), (PersonId, String)) {
    setup_with(World::new()).await
}

async fn setup_with(w: World) -> (World, Fixture, (PersonId, String), (PersonId, String)) {
    let acme = w.tenant("acme").await;
    let ann = w.member(&acme, "Ann", None, &["member"]).await;
    let ben = w.member(&acme, "Ben", None, &["member"]).await;
    w.tenant_claim(
        &acme,
        acme.admin,
        "Acme renews every January.",
        claim("renewal", "January", "Acme renews every January."),
    )
    .await;
    (w, acme, ann, ben)
}

fn id_of(r: &Resp) -> String {
    r.json()["id"].as_str().unwrap().to_owned()
}

async fn new_thread(w: &World, token: &str, title: &str) -> String {
    let r = w
        .post("/v1/threads", token, json!({ "title": title }))
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    id_of(&r)
}

async fn ask(w: &World, token: &str, thread: &str, message: &str) {
    let r = w
        .post(
            &format!("/v1/threads/{thread}/ask"),
            token,
            json!({ "message": message }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let events = parse_sse(&r.text());
    assert!(names(&events).contains(&"turn"), "{events:?}");
}

async fn detail(w: &World, token: &str, thread: &str) -> Value {
    let r = w.get(&format!("/v1/threads/{thread}"), token).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()
}

async fn turn_ids(w: &World, token: &str, thread: &str) -> Vec<String> {
    detail(w, token, thread).await["turns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap().to_owned())
        .collect()
}

async fn fork(w: &World, token: &str, thread: &str, body: Value) -> Resp {
    w.post(&format!("/v1/threads/{thread}/fork"), token, body)
        .await
}

fn row<'a>(list: &'a Value, id: &str) -> &'a Value {
    list["threads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == id)
        .unwrap()
}

#[tokio::test]
async fn fork_route_branches_and_reports_counts() {
    let (w, _, (_, ann), _) = setup().await;
    let parent = new_thread(&w, &ann, "Renewals").await;
    ask(&w, &ann, &parent, "When does Acme renew?").await;
    ask(&w, &ann, &parent, "When does Acme renew again?").await;
    ask(&w, &ann, &parent, "And the renewal after that?").await;
    let turns = turn_ids(&w, &ann, &parent).await;

    let r = fork(
        &w,
        &ann,
        &parent,
        json!({ "turn": turns[1], "mode": "branch" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let b = r.json();
    let branch = b["id"].as_str().unwrap().to_owned();
    assert_ne!(branch, parent);
    assert_eq!(b["role"], "owner");
    assert_eq!(b["title"], "");
    assert_eq!(b["shared"], false);
    assert_eq!(b["carried"], 2);
    assert_eq!(b["left_out"], 0);
    assert_eq!(b["origin_kind"], "branch");
    assert_eq!(b["parent_title"], "Renewals");
    assert_eq!(
        b["origin"],
        json!({
            "kind": "branch", "parent": parent, "turn": turns[1], "at_index": 1,
            "parent_title": "Renewals",
        })
    );

    // The branch holds the first two turns; the parent keeps its three and lists the branch.
    let bd = detail(&w, &ann, &branch).await;
    let copied = bd["turns"].as_array().unwrap();
    assert_eq!(copied.len(), 2);
    assert_eq!(copied[0]["message"], "When does Acme renew?");
    assert_eq!(copied[1]["message"], "When does Acme renew again?");
    assert_ne!(copied[0]["id"], turns[0].as_str());
    assert_eq!(bd["origin"]["kind"], "branch");
    assert_eq!(bd["origin"]["parent_title"], "Renewals");
    assert_eq!(bd["carried"], Value::Null);
    assert_eq!(bd["forks"], json!([]));

    let pd = detail(&w, &ann, &parent).await;
    assert_eq!(pd["turns"].as_array().unwrap().len(), 3);
    assert_eq!(pd["origin"], Value::Null);
    let forks = pd["forks"].as_array().unwrap();
    assert_eq!(forks.len(), 1);
    assert_eq!(forks[0]["id"], branch.as_str());
    assert_eq!(forks[0]["kind"], "branch");
    assert_eq!(forks[0]["title"], "");
    assert!(forks[0]["updated_at"].is_string());

    let list = w.get("/v1/threads", &ann).await.json();
    assert_eq!(row(&list, &branch)["origin_kind"], "branch");
    assert_eq!(row(&list, &branch)["parent_title"], "Renewals");
    assert_eq!(row(&list, &parent)["origin_kind"], Value::Null);
    assert_eq!(row(&list, &parent)["parent_title"], Value::Null);
}

#[tokio::test]
async fn fork_route_split_returns_carried_text() {
    let (w, _, (_, ann), _) = setup().await;
    let parent = new_thread(&w, &ann, "Renewals").await;
    ask(&w, &ann, &parent, "When does Acme renew?").await;
    ask(&w, &ann, &parent, "When does Acme renew again?").await;
    let turns = turn_ids(&w, &ann, &parent).await;

    let r = fork(
        &w,
        &ann,
        &parent,
        json!({ "turn": turns[1], "mode": "split" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let s = r.json();
    let split = s["id"].as_str().unwrap().to_owned();
    assert_eq!(s["carried"], 2);
    assert_eq!(s["left_out"], 0);
    assert_eq!(s["origin_kind"], "split");
    assert_eq!(s["origin"]["kind"], "split");
    // The common world's summariser answers "Summary [1]".
    assert_eq!(s["carried_text"], "Summary [1]");

    let sd = detail(&w, &ann, &split).await;
    assert_eq!(sd["turns"], json!([]));
    assert_eq!(sd["carried"], "Summary [1]");
    assert_eq!(sd["origin"]["parent"], parent.as_str());
    assert_eq!(sd["origin"]["at_index"], 1);
    let pd = detail(&w, &ann, &parent).await;
    assert_eq!(pd["forks"][0]["kind"], "split");

    // A summary that comes back empty carries nothing: 422.
    *w.hook.lock().unwrap() = Some(Box::new(|req| {
        (req.purpose == ko_models::Purpose::Summary).then(|| Ok(json!({ "summary": "  " })))
    }));
    let r = fork(
        &w,
        &ann,
        &parent,
        json!({ "turn": turns[1], "mode": "split" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.text());
    assert_eq!(r.json()["code"], "nothing_to_carry");
}

#[tokio::test]
async fn fork_route_refuses_bad_mode_and_unknown_turn() {
    let (w, f, (_, ann), (ben_id, ben)) = setup().await;
    let parent = new_thread(&w, &ann, "Renewals").await;
    ask(&w, &ann, &parent, "When does Acme renew?").await;
    let turn = turn_ids(&w, &ann, &parent).await.remove(0);
    let other = new_thread(&w, &ann, "Other").await;
    ask(&w, &ann, &other, "When does Acme renew there?").await;
    let other_turn = turn_ids(&w, &ann, &other).await.remove(0);

    for body in [
        json!({ "turn": turn, "mode": "merge" }),
        json!({ "turn": turn }),
        json!({ "turn": turn, "mode": 3 }),
        json!({ "mode": "branch" }),
        json!({ "turn": "nope", "mode": "branch" }),
    ] {
        let r = fork(&w, &ann, &parent, body.clone()).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{body}: {}", r.text());
    }
    let r = fork(
        &w,
        &ann,
        "not-an-id",
        json!({ "turn": turn, "mode": "branch" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    for t in [BAD_ID, other_turn.as_str()] {
        let r = fork(&w, &ann, &parent, json!({ "turn": t, "mode": "branch" })).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{t}: {}", r.text());
    }
    let r = fork(&w, &ann, BAD_ID, json!({ "turn": turn, "mode": "branch" })).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // No token: 401.
    let r = w
        .send(
            Method::POST,
            &format!("/v1/threads/{parent}/fork"),
            None,
            Some(json!({ "turn": turn, "mode": "branch" })),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    // Nothing was made by any of these.
    let list = w.get("/v1/threads", &ann).await.json();
    assert_eq!(list["threads"].as_array().unwrap().len(), 2);

    // An erased person is refused, as asking is.
    let own = new_thread(&w, &ben, "Mine").await;
    ask(&w, &ben, &own, "When does Acme renew?").await;
    let own_turn = turn_ids(&w, &ben, &own).await.remove(0);
    let done = w
        .post(
            &format!("/v1/people/{ben_id}/erase"),
            &f.admin_token,
            json!({}),
        )
        .await;
    assert_eq!(done.status, StatusCode::OK, "{}", done.text());
    let r = fork(
        &w,
        &ben,
        &own,
        json!({ "turn": own_turn, "mode": "branch" }),
    )
    .await;
    assert!(
        r.status == StatusCode::UNAUTHORIZED
            || (r.status == StatusCode::FORBIDDEN && r.json()["code"] == "person_erased"),
        "{} {}",
        r.status,
        r.text()
    );
}

#[tokio::test]
async fn fork_of_unreadable_thread_is_404() {
    let (w, _, (_, ann), (_, ben)) = setup().await;
    let parent = new_thread(&w, &ann, "Renewals").await;
    ask(&w, &ann, &parent, "When does Acme renew?").await;
    let turn = turn_ids(&w, &ann, &parent).await.remove(0);
    for mode in ["branch", "split"] {
        let r = fork(&w, &ben, &parent, json!({ "turn": turn, "mode": mode })).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{mode}: {}", r.text());
        assert_eq!(r.json()["code"], "not_found");
    }
    assert!(
        w.get("/v1/threads", &ben).await.json()["threads"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn thread_detail_shows_origin_and_forks() {
    let (w, _, (_, ann), (ben_id, ben)) = setup().await;
    let parent = new_thread(&w, &ann, "Renewals").await;
    ask(&w, &ann, &parent, "When does Acme renew?").await;
    let turn = turn_ids(&w, &ann, &parent).await.remove(0);
    let r = w
        .put(
            &format!("/v1/threads/{parent}/people/{ben_id}"),
            &ann,
            json!({ "role": "viewer" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());

    // A viewer branches: his own thread, naming the parent he can read.
    let r = fork(&w, &ben, &parent, json!({ "turn": turn, "mode": "branch" })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let his = id_of(&r);
    let bd = detail(&w, &ben, &his).await;
    assert_eq!(bd["role"], "owner");
    assert_eq!(bd["origin"]["parent_title"], "Renewals");
    // Ann cannot read Ben's branch: it is not among the parent's forks for her.
    assert_eq!(detail(&w, &ann, &parent).await["forks"], json!([]));
    assert_eq!(
        w.get(&format!("/v1/threads/{his}"), &ann).await.status,
        StatusCode::NOT_FOUND
    );
    // For Ben it is.
    let pd = detail(&w, &ben, &parent).await;
    assert_eq!(pd["forks"].as_array().unwrap().len(), 1);
    assert_eq!(pd["forks"][0]["id"], his.as_str());

    // Unshared from the parent, Ben still has his branch; the parent's title is not shown.
    let r = w
        .delete(&format!("/v1/threads/{parent}/people/{ben_id}"), &ann)
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let bd = detail(&w, &ben, &his).await;
    assert_eq!(bd["origin"]["parent"], parent.as_str());
    assert_eq!(bd["origin"]["kind"], "branch");
    assert_eq!(bd["origin"]["parent_title"], Value::Null);
    assert_eq!(bd["turns"].as_array().unwrap().len(), 1);
    let list = w.get("/v1/threads", &ben).await.json();
    assert_eq!(list["threads"].as_array().unwrap().len(), 1);
    assert_eq!(row(&list, &his)["origin_kind"], "branch");
    assert_eq!(row(&list, &his)["parent_title"], Value::Null);
    assert!(!list.to_string().contains("Renewals"));
}

fn multipart(name: &str, bytes: &[u8]) -> (String, Vec<u8>) {
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"placement\"\r\n\r\npersonal\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: text/markdown\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={BOUNDARY}"), body)
}

#[tokio::test]
async fn branch_attaches_readable_parent_files() {
    let (w, _, (_, ann), (ben_id, ben)) = setup_with(World::with_options(WorldOptions {
        vault: true,
        ..WorldOptions::default()
    }))
    .await;
    let (ct, body) = multipart("q3-notes.md", TERMS);
    let r = w.post_bytes("/v1/files", &ann, &ct, body).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let file = id_of(&r);
    let parent = new_thread(&w, &ann, "Renewals").await;
    let r = w
        .post(
            &format!("/v1/threads/{parent}/ask"),
            &ann,
            json!({ "message": "When does Acme renew?", "attachments": [file] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(
        detail(&w, &ann, &parent).await["attachments"]["items"][0]["name"],
        "q3-notes.md"
    );
    let turn = turn_ids(&w, &ann, &parent).await.remove(0);

    // Her branch carries the file she can read.
    let r = fork(&w, &ann, &parent, json!({ "turn": turn, "mode": "branch" })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let branch = id_of(&r);
    let bd = detail(&w, &ann, &branch).await;
    let items = bd["attachments"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{bd}");
    assert_eq!(items[0]["id"], file.as_str());
    // A new chat from here carries none.
    let r = fork(&w, &ann, &parent, json!({ "turn": turn, "mode": "split" })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let split = id_of(&r);
    let sd = detail(&w, &ann, &split).await;
    assert!(
        sd.get("attachments").is_none()
            || sd["attachments"]["items"].as_array().unwrap().is_empty(),
        "{sd}"
    );

    // Ben, a viewer of the parent, cannot read her personal file: his branch does not get it.
    let r = w
        .put(
            &format!("/v1/threads/{parent}/people/{ben_id}"),
            &ann,
            json!({ "role": "viewer" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let pd = detail(&w, &ben, &parent).await;
    assert_eq!(pd["attachments"]["hidden"], 1, "{pd}");
    let visible: Vec<String> = pd["turns"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t.get("hidden").is_none())
        .map(|t| t["id"].as_str().unwrap().to_owned())
        .collect();
    if let Some(t) = visible.first() {
        let r = fork(&w, &ben, &parent, json!({ "turn": t, "mode": "branch" })).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
        let his = id_of(&r);
        let hd = detail(&w, &ben, &his).await;
        let items = hd
            .get("attachments")
            .and_then(|a| a["items"].as_array().cloned())
            .unwrap_or_default();
        assert!(items.is_empty(), "{hd}");
        assert!(!hd.to_string().contains("q3-notes.md"), "{hd}");
    }
}

#[tokio::test]
async fn fork_is_audited_with_ids_only() {
    let (w, f, (_, ann), _) = setup().await;
    let parent = new_thread(&w, &ann, "SECRETTITLE renewals").await;
    ask(&w, &ann, &parent, "When does Acme renew? SECRETWORDS").await;
    let turn = turn_ids(&w, &ann, &parent).await.remove(0);
    let r = fork(&w, &ann, &parent, json!({ "turn": turn, "mode": "branch" })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let branch = id_of(&r);
    let r = fork(&w, &ann, &parent, json!({ "turn": turn, "mode": "split" })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let split = id_of(&r);

    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let sys = rt.system_ctx();
    let store = rt.graph.system_store(&sys).unwrap();
    let entries = store
        .nodes_by_type(
            &sys,
            &ko_store::Ref::main(),
            &ko_kernel::TypeName::new("AuditEntry"),
        )
        .await
        .unwrap();
    let mut details: Vec<Value> = entries
        .iter()
        .filter(|n| n.props["action"] == "fork_thread")
        .map(|n| n.props["detail"].clone())
        .collect();
    details.sort_by_key(|d| d["mode"].as_str().unwrap().to_owned());
    assert_eq!(
        details,
        vec![
            json!({ "from": parent, "to": branch, "mode": "branch" }),
            json!({ "from": parent, "to": split, "mode": "split" }),
        ]
    );
    let all = serde_json::to_string(&entries).unwrap();
    for needle in ["SECRETTITLE", "SECRETWORDS", "Summary [1]"] {
        assert!(!all.contains(needle), "{needle} in the audit ledger");
    }
}
