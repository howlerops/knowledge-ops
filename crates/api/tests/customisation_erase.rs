#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Spec 0100: erasing a person also erases their customisations. The admin erase route deletes
//! their personal items and choices, keeps what others use without the author, queues the purge,
//! and after the purge nothing they stored is readable at any old commit.

mod common;

use std::collections::BTreeSet;

use axum::http::StatusCode;
use common::{Fixture, World, WorldOptions, ts};
use ko_api::{Identity, erase_person_customisation};
use ko_kernel::{
    Actor, BranchName, Cause, CommitId, NodeId, Person, PersonId, Record, Team, TeamId,
};
use ko_store::Ref;
use serde_json::{Value, json};
use uuid::Uuid;

/// What Ann typed that is only hers: names and theme font values (the only free text a theme
/// allows). Two versions of the private item, so an old version exists.
const PRIVATE_NAME: &str = "Ann private ZQX-NAME-1";
const OLD_FONT: &str = "ZqxOldFontOne";
const NEW_FONT: &str = "ZqxSentinelFont";
const LATE_NAME: &str = "Ann second ZQX-NAME-2";
const LATE_FONT: &str = "ZqxLateFontTwo";
/// Ann shared this one with her team: the copy stays, without her.
const SHARED_NAME: &str = "Team palette ZQX-SHARED-3";
const SHARED_FONT: &str = "ZqxSharedFontThree";
/// Bob's own, which must never be touched.
const BOB_NAME: &str = "Bob keys ZQX-BOB-4";

const ERASED: &[&str] = &[
    PRIVATE_NAME,
    OLD_FONT,
    NEW_FONT,
    LATE_NAME,
    LATE_FONT,
    "ZQX-NAME-1",
    "ZQX-NAME-2",
];

fn iid(n: u128) -> String {
    Uuid::from_u128(0xc0de_0100_0000 + n).to_string()
}

fn world() -> World {
    World::with_options(WorldOptions {
        vault: true,
        ..WorldOptions::default()
    })
}

async fn team(w: &World, f: &Fixture, n: u128, name: &str) -> TeamId {
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let id = TeamId::from_uuid(Uuid::from_u128(0x7ea0_0100_0000 + n));
    let mut tx = rt
        .graph
        .tx(&rt.ctx(Actor::Person(f.admin)), &BranchName::main())
        .await
        .unwrap();
    tx.put(Record::new(Team {
        id,
        name: name.to_owned(),
    }))
    .unwrap();
    tx.commit_at(Cause::Human, "team", vec![], ts())
        .await
        .unwrap();
    id
}

async fn add(
    w: &World,
    f: &Fixture,
    name: &str,
    roles: &[&str],
    teams: &[TeamId],
) -> (PersonId, String) {
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let person = Person {
        id: PersonId::new(),
        display_name: name.to_owned(),
        email: None,
        manager: Some(f.admin),
        locale: None,
    };
    let id = person.id;
    rt.graph
        .add_person(&rt.ctx(Actor::Person(f.admin)), person, roles, teams)
        .await
        .unwrap();
    let token = format!("{}-{}", name.to_lowercase(), f.slug);
    w.tokens.insert(
        &token,
        Identity {
            tenant: f.tenant,
            person: id,
        },
    );
    (id, token)
}

fn theme(font: &str) -> Value {
    json!({ "theme": { "font-sans": font } })
}

fn item(kind: &str, name: &str, content: Value) -> Value {
    json!({ "kind": kind, "name": name, "scope": "personal", "content": content })
}

async fn put_new(w: &World, token: &str, id: &str, body: Value) {
    let r = w.put(&format!("/v1/custom/items/{id}"), token, body).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
}

struct Scene {
    w: World,
    f: Fixture,
    ann: (PersonId, String),
    bob: (PersonId, String),
    /// The id of the team copy Ann's shared item became.
    copy: String,
    /// The id of Bob's team item Ann turned on.
    bobs: String,
}

/// Ann: a private theme (two versions), a second private theme, a shared theme (its team copy
/// is used by Bob) and a choice to use Bob's team item. Bob: his own personal and shared items.
async fn scene() -> Scene {
    let w = world();
    let f = w.tenant("acme").await;
    let t = team(&w, &f, 1, "core").await;
    let ann = add(&w, &f, "Ann", &["member"], &[t]).await;
    let bob = add(&w, &f, "Bob", &["member"], &[t]).await;

    put_new(
        &w,
        &ann.1,
        &iid(1),
        item("theme", PRIVATE_NAME, theme(OLD_FONT)),
    )
    .await;
    let r = w
        .raw(
            axum::http::Method::PUT,
            &format!("/v1/custom/items/{}", iid(1)),
            Some(&ann.1),
            Some(item("theme", PRIVATE_NAME, theme(NEW_FONT))),
            &[("if-match", "1")],
        )
        .await;
    assert_eq!(r.status(), StatusCode::OK);
    put_new(
        &w,
        &ann.1,
        &iid(2),
        item("theme", LATE_NAME, theme(LATE_FONT)),
    )
    .await;
    put_new(
        &w,
        &ann.1,
        &iid(3),
        item("theme", SHARED_NAME, theme(SHARED_FONT)),
    )
    .await;
    let shared = w
        .post(
            &format!("/v1/custom/items/{}/share", iid(3)),
            &ann.1,
            json!({ "team": t.to_string() }),
        )
        .await;
    assert_eq!(shared.status, StatusCode::CREATED, "{}", shared.text());
    let copy = shared.json()["id"].as_str().unwrap().to_owned();

    put_new(
        &w,
        &bob.1,
        &iid(4),
        item("keys", BOB_NAME, json!({"nav.ask": "mod+1"})),
    )
    .await;
    let bobs = w
        .post(
            &format!("/v1/custom/items/{}/share", iid(4)),
            &bob.1,
            json!({ "team": t.to_string() }),
        )
        .await
        .json()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = w
        .post(
            &format!("/v1/custom/items/{bobs}/enable"),
            &ann.1,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    Scene {
        w,
        f,
        ann,
        bob,
        copy,
        bobs,
    }
}

/// Everything the store can return for the tenant, as one string: every commit reachable from
/// any branch, every node changed in any commit read at every commit, the pairwise diffs and
/// text search at every commit.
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
        for q in ["ZQX", "Zqx", "private", "palette"] {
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

/// Every version of node `id` at every commit of `main`, as JSON text.
async fn versions_of(w: &World, f: &Fixture, id: &str) -> Vec<String> {
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let sys = rt.system_ctx();
    let store = rt.graph.system_store(&sys).unwrap();
    let node: NodeId = NodeId::from_uuid(id.parse().unwrap());
    let mut out = Vec::new();
    for c in store.log(&sys, &Ref::main(), 100_000).await.unwrap() {
        let at = Ref::Commit(c.id.clone());
        if let Some(n) = store.get_node(&sys, &at, node).await.unwrap() {
            let text = serde_json::to_string(&n).unwrap();
            if !out.contains(&text) {
                out.push(text);
            }
        }
    }
    out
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
async fn after_erase_and_purge_no_old_commit_holds_the_persons_items() {
    let s = scene().await;

    // Before: the scene wrote every word, including the old version of the private item.
    let before = everything(&s.w, &s.f).await;
    assert_eq!(leaks(&before).len(), ERASED.len(), "the scene wrote them");
    assert!(before.contains(SHARED_NAME) && before.contains(BOB_NAME));
    let copy_before = versions_of(&s.w, &s.f, &s.copy).await;
    assert!(
        copy_before.iter().any(|v| v.contains(&s.ann.0.to_string())),
        "the copy names Ann as its author: {copy_before:?}"
    );

    let body = erase(&s, s.ann.0).await;
    // Three personal items (private, second, and the source of the shared copy), one team copy
    // kept without her, one choice.
    assert_eq!(body["custom_items"], 3, "{body}");
    assert_eq!(body["custom_unattributed"], 1, "{body}");
    assert_eq!(body["custom_choices"], 1, "{body}");
    assert_eq!(body["purge"]["state"], "done", "{body}");

    // Nothing of hers is readable at any commit, in any node, diff, search or message.
    let after = everything(&s.w, &s.f).await;
    assert_eq!(leaks(&after), Vec::<&str>::new());
    for needle in ERASED {
        assert!(!s.w.history_contains(&s.f, needle).await, "{needle}");
    }
    assert!(s.w.history_contains(&s.f, SHARED_FONT).await);
    // Her personal items' own nodes read as nothing at any commit (a tombstone has no props).
    for n in [1, 2] {
        for v in versions_of(&s.w, &s.f, &iid(n)).await {
            assert!(
                !v.contains("ZQX") && !v.contains("Zqx"),
                "item {n} still holds text: {v}"
            );
        }
    }

    // They are gone through the API too.
    for n in [1, 2, 3] {
        let r =
            s.w.get(&format!("/v1/custom/items/{}", iid(n)), &s.ann.1)
                .await;
        // Spec 0196: she is refused as a person now, not told the item is missing.
        assert_eq!(r.status, StatusCode::FORBIDDEN, "item {n}");
        assert_eq!(r.json()["code"], "person_erased", "item {n}");
    }
    let mine = s.w.get("/v1/custom/items?scope=personal", &s.ann.1).await;
    assert_eq!(mine.status, StatusCode::FORBIDDEN, "{}", mine.text());

    // The shared copy stays for the team, with its content, and has no author at any version.
    let copy =
        s.w.get(&format!("/v1/custom/items/{}", s.copy), &s.bob.1)
            .await;
    assert_eq!(copy.status, StatusCode::OK, "{}", copy.text());
    assert_eq!(copy.json()["author"], Value::Null);
    assert_eq!(copy.json()["name"], SHARED_NAME);
    assert_eq!(
        copy.json()["content"],
        json!({"theme": {"font-sans": SHARED_FONT}})
    );
    for v in versions_of(&s.w, &s.f, &s.copy).await {
        assert!(
            !v.contains(&s.ann.0.to_string()),
            "an old version of the copy names Ann: {v}"
        );
    }
    // Bob's items and Ann's choice's target are untouched.
    assert!(after.contains(BOB_NAME));
    let bobs =
        s.w.get(&format!("/v1/custom/items/{}", s.bobs), &s.bob.1)
            .await
            .json();
    assert_eq!(bobs["author"], json!(s.bob.0));
    assert_eq!(bobs["content"], json!({"nav.ask": "mod+1"}));
    let mine =
        s.w.get(&format!("/v1/custom/items/{}", iid(4)), &s.bob.1)
            .await;
    assert_eq!(mine.status, StatusCode::OK);

    // The erasure is listed as a person erasure and its purge is done.
    let list = s.w.get("/v1/admin/erasures", &s.f.admin_token).await.json();
    let rows = list["erasures"].as_array().unwrap();
    assert!(!rows.is_empty());
    assert!(rows.iter().all(|e| e["purge"]["state"] == "done"), "{list}");
}

#[tokio::test]
async fn a_second_erase_finds_nothing_and_writes_no_commit() {
    let s = scene().await;
    erase(&s, s.ann.0).await;
    let rt = s.w.rt.tenant(s.f.tenant).await.unwrap();
    let sys = rt.system_ctx();
    let store = rt.graph.system_store(&sys).unwrap();
    let before = store
        .log(&sys, &Ref::main(), 100_000)
        .await
        .unwrap()
        .iter()
        .filter(|c| c.meta.message.contains("customisation"))
        .count();

    let again = erase(&s, s.ann.0).await;
    assert_eq!(again["custom_items"], 0, "{again}");
    assert_eq!(again["custom_unattributed"], 0, "{again}");
    assert_eq!(again["custom_choices"], 0, "{again}");
    let after = store
        .log(&sys, &Ref::main(), 100_000)
        .await
        .unwrap()
        .iter()
        .filter(|c| c.meta.message.contains("customisation"))
        .count();
    assert_eq!(before, after, "no second customisation commit");

    // The function says the same, and carries no commit.
    let done = erase_person_customisation(&rt, &rt.ctx(Actor::Person(s.f.admin)), s.ann.0)
        .await
        .unwrap();
    assert_eq!(
        (
            done.personal_items,
            done.unattributed,
            done.choices,
            done.commit
        ),
        (0, 0, 0, None)
    );
}

#[tokio::test]
async fn only_an_eraser_may_erase_and_another_tenant_is_never_touched() {
    let s = scene().await;

    // A member cannot erase anyone (route), nor call the function.
    let r =
        s.w.post(
            &format!("/v1/people/{}/erase", s.ann.0),
            &s.bob.1,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
    let rt = s.w.rt.tenant(s.f.tenant).await.unwrap();
    let refused = erase_person_customisation(&rt, &rt.ctx(Actor::Person(s.bob.0)), s.ann.0).await;
    assert!(refused.is_err());
    let still =
        s.w.get(&format!("/v1/custom/items/{}", iid(1)), &s.ann.1)
            .await;
    assert_eq!(still.status, StatusCode::OK);

    // A rival tenant with the same words.
    let f2 = s.w.tenant("rival").await;
    let t2 = team(&s.w, &f2, 2, "core").await;
    let (ann2, ann2_t) = add(&s.w, &f2, "Ann", &["member"], &[t2]).await;
    put_new(
        &s.w,
        &ann2_t,
        &iid(1),
        item("theme", PRIVATE_NAME, theme(NEW_FONT)),
    )
    .await;
    // Acme's admin does not know Ann of the rival.
    let r =
        s.w.post(
            &format!("/v1/people/{ann2}/erase"),
            &s.f.admin_token,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text());
    // And a context of the rival's tenant is refused for Acme's runtime.
    let rt2 = s.w.rt.tenant(f2.tenant).await.unwrap();
    assert!(
        erase_person_customisation(&rt, &rt2.ctx(Actor::Person(f2.admin)), s.ann.0)
            .await
            .is_err()
    );

    erase(&s, s.ann.0).await;
    let rival = everything(&s.w, &f2).await;
    assert!(rival.contains(PRIVATE_NAME) && rival.contains(NEW_FONT));
    let still =
        s.w.get(&format!("/v1/custom/items/{}", iid(1)), &ann2_t)
            .await;
    assert_eq!(still.status, StatusCode::OK, "{}", still.text());
}
