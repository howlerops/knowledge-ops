#![allow(clippy::unwrap_used)]
//! The M2 demo: the "easy data" path end to end over HTTP. A connector feeds a tenant, a
//! restricted issue stays out of reach, a conflict opens, and a scheduled brief reaches the
//! member's inbox. Every step asserts and the test fails fast.

mod common;

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use common::*;
use ko_connectors::{Page, restricted_label};
use ko_kernel::{BranchName, Cause, Label, Record, Role};
use ko_store::Ref;
use ko_worker::{Job, Worker};
use serde_json::{Value, json};

const OPEN: &str = "Acme payment terms are net 30 days.";
const SECRET: &str = "Acme secret rebate is 12 percent.";

fn pages() -> Vec<Page> {
    vec![
        Page {
            items: vec![
                issue("acme/api#1", OPEN, false, false),
                issue("acme/api#2", SECRET, true, false),
                issue("acme/api#3", "Old note about Acme logos.", false, false),
            ],
            next_cursor: Some("1".to_owned()),
            done: false,
        },
        // The third issue was deleted at the source.
        Page {
            items: vec![issue("acme/api#3", "", false, true)],
            next_cursor: Some("2".to_owned()),
            done: true,
        },
    ]
}

/// Clears a role for a label (tenant configuration; no endpoint does this yet).
async fn clear_role(w: &World, f: &Fixture, name: &str, label: Label) {
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let sys = rt.system_ctx();
    let view = rt.graph.view(&sys, &Ref::main()).await.unwrap();
    let mut role: Record<Role> = view
        .records::<Role>()
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.into_inner())
        .find(|r| r.value.name == name)
        .unwrap();
    role.value.clearances = role
        .value
        .clearances
        .union(&ko_kernel::LabelSet::from_labels([label]));
    let mut tx = rt.graph.tx(&sys, &BranchName::main()).await.unwrap();
    tx.put(role).unwrap();
    tx.commit_at(Cause::Human, "clear role", Vec::new(), ts())
        .await
        .unwrap();
}

fn node_types(r: &Resp) -> Vec<String> {
    r.json()["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["type"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn m2_demo() {
    let c = PagedConnector::new("tracker", pages());
    let w = World::with_connectors(vec![c]);

    // 1. A tenant with an admin and a member; the admin is cleared for the connector's
    //    restricted label, the member is not.
    let acme = w.tenant("acme").await;
    let admin = acme.admin_token.clone();
    let (_, ann) = w.member(&acme, "Ann", None, &["member"]).await;
    let label = restricted_label("tracker");
    assert_eq!(label.as_str(), "restricted:tracker");
    clear_role(&w, &acme, "admin", label).await;

    // 2. The admin triggers a sync. Both live issues are ingested (the deleted one is
    //    shredded before it can yield anything).
    w.script_ok(extraction(vec![
        claim("payment_terms", "net30", "Acme pays net 30 days."),
        {
            let mut c = claim(
                "rebate",
                "12 percent",
                "Acme gets a secret rebate of 12 percent.",
            );
            c["source"] = json!(2);
            c
        },
    ]));
    let r = w
        .post("/v1/connectors/tracker/sync", &admin, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text());
    let r = w.get("/v1/connectors", &admin).await;
    let last = r.json()["connectors"][0]["last_sync"].clone();
    assert_eq!(last["done"], true, "{}", r.text());
    assert_eq!(last["failed"], false);
    assert_eq!(
        last["shredded"], 1,
        "the deleted issue was not shredded: {last}"
    );
    assert_eq!(r.json()["connectors"][0]["cursor"], "2");

    // 3. The member asks a question only the open issue answers and gets a cited answer.
    let events = w.ask(&ann, "What are Acme's payment terms?").await;
    assert_eq!(*names(&events).last().unwrap(), "answer", "{events:?}");
    let answer = events.last().unwrap().1.clone();
    let cited: Vec<String> = answer["citations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["statement"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(cited, vec!["Acme pays net 30 days.".to_owned()]);
    assert!(!answer["text"].as_str().unwrap().contains("rebate"));

    // 4. The member cannot reach the restricted issue by search, by node id or by asking;
    //    the cleared admin can.
    let r = w.get("/v1/search?q=rebate&limit=50", &ann).await;
    assert!(!r.text().contains("12 percent"), "{}", r.text());
    assert!(
        node_types(&r)
            .iter()
            .all(|t| t != "Claim" && t != "Source" && t != "Document"),
        "{}",
        r.text()
    );
    let events = w.ask(&ann, "What rebate does Acme get?").await;
    assert_eq!(*names(&events).last().unwrap(), "unanswered", "{events:?}");
    assert!(
        !serde_json::to_string(&events)
            .unwrap()
            .contains("12 percent")
    );
    let r = w.get("/v1/search?q=rebate&limit=50", &admin).await;
    let found = r.json()["nodes"].as_array().unwrap().clone();
    let hit = found
        .iter()
        .find(|n| {
            n["type"] == "Claim"
                && n["props"]["statement"]
                    .as_str()
                    .is_some_and(|s| s.contains("12 percent"))
        })
        .unwrap_or_else(|| panic!("the cleared admin cannot find the restricted claim: {found:?}"));
    let hit_id = hit["id"].as_str().unwrap().to_owned();
    assert_eq!(
        w.get(&format!("/v1/nodes/{hit_id}"), &ann).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        w.get(&format!("/v1/nodes/{hit_id}"), &admin).await.status,
        StatusCode::OK
    );
    let events = w.ask(&admin, "What rebate does Acme get?").await;
    assert_eq!(*names(&events).last().unwrap(), "answer", "{events:?}");
    assert!(
        serde_json::to_string(&events)
            .unwrap()
            .contains("12 percent")
    );

    // 5. Ann's interview reply contradicts the issue: a conflict opens.
    w.script_ok(extraction(vec![claim(
        "payment_terms",
        "net60",
        "Acme pays net 60 days.",
    )]));
    w.interview(
        &ann,
        "Acme payment terms",
        &[("Acme pays net 60 days.", false)],
    )
    .await;
    let r = w.get("/v1/conflicts", &admin).await;
    let conflicts = r.json()["conflicts"].as_array().unwrap().clone();
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    assert_eq!(conflicts[0]["status"], "open");

    // 6. The admin creates a brief for members; a Tick at a fixed time runs it.
    let r = w
        .post(
            "/v1/briefs",
            &admin,
            json!({ "name": "Morning brief", "cron": "0 9 * * *", "roles": ["member"] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let skill = r.json()["id"].clone();
    let at: DateTime<Utc> = DateTime::parse_from_rfc3339("2023-11-15T09:00:30Z")
        .unwrap()
        .with_timezone(&Utc);
    w.rt.queue()
        .enqueue(Job::Tick {
            tenant: acme.tenant,
        })
        .await
        .unwrap();
    Worker::new(w.rt.clone()).run_until_idle(at).await;
    assert!(
        w.rt.queue().dead().await.is_empty(),
        "{:?}",
        w.rt.queue().dead().await
    );

    // 7. It appears in Ann's inbox and mentions the conflict, not the restricted content.
    let r = w.get("/v1/inbox", &ann).await;
    let inbox = r.json()["inbox"].as_array().unwrap().clone();
    assert_eq!(inbox.len(), 1, "{}", r.text());
    assert_eq!(inbox[0]["skill"], skill);
    let output = inbox[0]["output"].as_str().unwrap().to_owned();
    assert!(output.contains("Open conflicts: 1"), "{output}");
    // (The agenda lists Ann's own unanswered question, which says "rebate"; the issue's
    // content is what must not appear.)
    for secret in ["12 percent", "secret rebate", "net 12"] {
        assert!(!output.contains(secret), "{output}");
    }
    assert!(!r.text().contains("12 percent"));
    // Nobody else sees Ann's inbox.
    assert!(
        w.get("/v1/inbox", &admin).await.json()["inbox"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // 8. The ledger shows connector commits and a skill commit.
    let r = w.get("/v1/ledger?limit=500", &admin).await;
    let commits = r.json()["commits"].as_array().unwrap().clone();
    let by_connector: Vec<&Value> = commits
        .iter()
        .filter(|c| c["cause"]["connector"]["name"] == "tracker")
        .collect();
    assert!(by_connector.len() >= 2, "{commits:?}");
    assert!(
        commits
            .iter()
            .any(|c| c["actor"] == "system" && c["cause"].get("skill").is_some()),
        "{commits:?}"
    );
}
