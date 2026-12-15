#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Spec 0218: commit messages are kept for good, so a person's name must never be shown from
//! them. Adding a person commits `add person <id>`; a message written before that names the
//! person, and `GET /v1/ledger` and `GET /v1/audit` show it without the name. After the person
//! is erased, neither shows their name anywhere.

mod common;

use axum::http::StatusCode;
use common::*;
use ko_kernel::{BranchName, Cause, Person, Record};
use serde_json::json;

/// A name no other text in the tenant holds.
const NAME: &str = "Zelda Quixotic";

#[tokio::test]
async fn an_erased_person_is_named_in_neither_the_ledger_nor_the_audit() {
    let w = World::with_options(WorldOptions {
        vault: true,
        ..WorldOptions::default()
    });
    let f = w.tenant("acme").await;
    let (zelda, _) = w.member(&f, NAME, None, &["member"]).await;

    // A commit as the server wrote it before spec 0218: the name in the message.
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let sys = rt.system_ctx();
    let mut tx = rt.graph.tx(&sys, &BranchName::main()).await.unwrap();
    tx.put(Record::new(Person {
        id: zelda,
        display_name: NAME.to_owned(),
        email: None,
        manager: Some(f.admin),
        locale: None,
    }))
    .unwrap();
    tx.commit(Cause::Human, &format!("add person {NAME}"), Vec::new())
        .await
        .unwrap();

    // Before the erasure: the new line carries the id, the old one no name.
    let ledger = w.get("/v1/ledger?limit=500", &f.admin_token).await;
    assert_eq!(ledger.status, StatusCode::OK);
    let text = ledger.text();
    assert!(!text.contains(NAME), "{text}");
    let messages: Vec<String> = ledger.json()["commits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["message"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        messages.contains(&format!("add person {zelda}")),
        "{messages:?}"
    );
    assert!(messages.contains(&"add person".to_owned()), "{messages:?}");

    let r = w
        .post(
            &format!("/v1/people/{zelda}/erase"),
            &f.admin_token,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());

    let ledger = w.get("/v1/ledger?limit=500", &f.admin_token).await;
    assert_eq!(ledger.status, StatusCode::OK);
    assert!(!ledger.text().contains(NAME), "{}", ledger.text());
    for word in NAME.split(' ') {
        assert!(!ledger.text().contains(word), "{}", ledger.text());
    }
    let audit = w.get("/v1/audit?limit=1000", &f.admin_token).await;
    assert_eq!(audit.status, StatusCode::OK);
    let audit = audit.text();
    assert!(audit.lines().count() > 3, "{audit}");
    for word in NAME.split(' ') {
        assert!(!audit.contains(word), "{audit}");
    }
}
