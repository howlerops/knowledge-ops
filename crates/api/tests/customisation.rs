#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Customisation as data (spec 0098): the four kinds, the three scopes, precedence, validation,
//! privacy, sharing, `If-Match`, the ledger and a bad item. The test world has no teams, so this
//! file makes its own (graph records) and people in them.

mod common;

use axum::http::{Method, StatusCode};
use common::{Fixture, Resp, World, ts};
use http_body_util::BodyExt;
use ko_api::{Identity, erase_person_customisation};
use ko_kernel::{
    Actor, BranchName, Cause, Label, LabelSet, Node, NodeId, Person, PersonId, Record, Team,
    TeamId, TypeName,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

fn iid(n: u128) -> String {
    Uuid::from_u128(0xc0de_0000 + n).to_string()
}

async fn team(w: &World, f: &Fixture, n: u128, name: &str) -> TeamId {
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let id = TeamId::from_uuid(Uuid::from_u128(0x7ea0_0000 + n));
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

async fn call(
    w: &World,
    method: Method,
    uri: &str,
    token: &str,
    body: Option<Value>,
    headers: &[(&str, &str)],
) -> Resp {
    let response = w.raw(method, uri, Some(token), body, headers).await;
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    Resp {
        status,
        headers,
        body: bytes.to_vec(),
    }
}

fn body(kind: &str, name: &str, scope: &str, content: Value) -> Value {
    json!({ "kind": kind, "name": name, "scope": scope, "content": content })
}

fn mandatory_body(kind: &str, name: &str, content: Value) -> Value {
    json!({ "kind": kind, "name": name, "scope": "org", "content": content, "mandatory": true })
}

/// Creates an item (no `If-Match`), asserting 201.
async fn create(w: &World, token: &str, id: &str, b: Value) -> Value {
    let r = w.put(&format!("/v1/custom/items/{id}"), token, b).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    r.json()
}

async fn replace(w: &World, token: &str, id: &str, version: u64, b: Value) -> Resp {
    call(
        w,
        Method::PUT,
        &format!("/v1/custom/items/{id}"),
        token,
        Some(b),
        &[("if-match", &version.to_string())],
    )
    .await
}

async fn share(w: &World, token: &str, id: &str, team: TeamId) -> Resp {
    w.post(
        &format!("/v1/custom/items/{id}/share"),
        token,
        json!({ "team": team.to_string() }),
    )
    .await
}

async fn effective(w: &World, token: &str) -> Value {
    let r = w.get("/v1/custom/effective", token).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()
}

struct Cast {
    w: World,
    f: Fixture,
    t: TeamId,
    ann: (PersonId, String),
    bob: (PersonId, String),
    dan: (PersonId, String),
    lead: (PersonId, String),
    outsider: (PersonId, String),
}

/// Ann, Bob, Dan and a lead in team T; an outsider in team U; the admin.
async fn cast() -> Cast {
    let w = World::new();
    let f = w.tenant("acme").await;
    let t = team(&w, &f, 1, "core").await;
    let u = team(&w, &f, 2, "other").await;
    let ann = add(&w, &f, "Ann", &["member"], &[t]).await;
    let bob = add(&w, &f, "Bob", &["member"], &[t]).await;
    let dan = add(&w, &f, "Dan", &["member"], &[t]).await;
    let lead = add(&w, &f, "Lea", &["lead"], &[t]).await;
    let outsider = add(&w, &f, "Oz", &["member"], &[u]).await;
    Cast {
        w,
        f,
        t,
        ann,
        bob,
        dan,
        lead,
        outsider,
    }
}

// ------------------------------------------------------------------ precedence

/// The four contents of one kind, highest source first: mandatory org, personal, team (shared
/// by Bob), org default.
fn contents(kind: &str) -> [Value; 4] {
    match kind {
        "settings" => [
            json!({"text_size": "large"}),
            json!({"text_size": "small", "density": "compact", "theme_mode": "dark"}),
            json!({"text_size": "medium", "density": "comfortable", "theme_mode": "light", "reduce_motion": true}),
            json!({"text_size": "medium", "density": "comfortable", "theme_mode": "light", "reduce_motion": false, "ui_scale_percent": 120}),
        ],
        "keys" => [
            json!({"nav.ask": "mod+1"}),
            json!({"nav.ask": "mod+2", "nav.vault": "mod+3", "thread.new": "mod+n"}),
            json!({"nav.vault": "mod+4", "thread.new": "mod+m", "sidebar.toggle": "mod+b"}),
            json!({"sidebar.toggle": "mod+;", "evidence.toggle": "mod+e"}),
        ],
        "theme" => [
            json!({"light": {"accent": "#111111"}}),
            json!({"light": {"accent": "#222222", "bg": "#222223"}, "dark": {"accent": "#222224"}}),
            json!({"light": {"bg": "#333333", "surface": "#333334"}, "dark": {"accent": "#333335", "bg": "#333336"}}),
            json!({"light": {"surface": "#444444", "text": "#444445"}, "theme": {"radius": "4px"}}),
        ],
        _ => [100, 200, 300, 400]
            .map(|n| json!({"root": {"id": "main", "children": [{"id": "sidebar", "size": n}]}})),
    }
}

#[tokio::test]
async fn precedence_per_kind_with_all_four_sources_and_each_part_names_its_source() {
    let c = cast().await;
    let (w, admin) = (&c.w, c.f.admin_token.as_str());
    let (ann, bob) = (c.ann.1.as_str(), c.bob.1.as_str());

    for (n, kind) in ["settings", "keys", "theme", "layout"]
        .into_iter()
        .enumerate()
    {
        let n = (n as u128 + 1) * 10;
        let [mand, pers, team, org] = contents(kind);
        // Org default is not mandatory; the mandatory one is.
        create(w, admin, &iid(n), mandatory_body(kind, "mand", mand)).await;
        create(w, admin, &iid(n + 1), body(kind, "org", "org", org)).await;
        create(w, ann, &iid(n + 2), body(kind, "mine", "personal", pers)).await;
        create(w, bob, &iid(n + 3), body(kind, "bobs", "personal", team)).await;
        let shared = share(w, bob, &iid(n + 3), c.t).await;
        assert_eq!(shared.status, StatusCode::CREATED, "{}", shared.text());
        // Off until Ann turns it on.
        let copy = shared.json();
        assert_eq!(copy["enabled"], false);
        let on = w
            .post(
                &format!("/v1/custom/items/{}/enable", copy["id"].as_str().unwrap()),
                ann,
                json!({}),
            )
            .await;
        assert_eq!(on.status, StatusCode::OK, "{}", on.text());
    }

    let e = effective(w, ann).await;
    assert_eq!(
        e["order"],
        json!(["org_mandatory", "personal", "team", "org", "default"])
    );
    assert_eq!(e["skipped"], json!([]));
    let src = |kind: &str, key: &str| e[kind]["from"][key]["source"].as_str().unwrap().to_owned();

    // settings
    assert_eq!(e["settings"]["value"]["text_size"], "large");
    assert_eq!(src("settings", "text_size"), "org_mandatory");
    assert_eq!(e["settings"]["value"]["density"], "compact");
    assert_eq!(src("settings", "density"), "personal");
    assert_eq!(e["settings"]["value"]["theme_mode"], "dark");
    assert_eq!(e["settings"]["value"]["reduce_motion"], true);
    assert_eq!(src("settings", "reduce_motion"), "team");
    assert_eq!(e["settings"]["value"]["ui_scale_percent"], 120);
    assert_eq!(src("settings", "ui_scale_percent"), "org");
    assert_eq!(src("settings", "send_on_enter"), "default");
    assert_eq!(e["settings"]["from"]["text_size"]["name"], "mand");
    assert_eq!(
        e["settings"]["from"]["reduce_motion"]["scope"],
        format!("team:{}", c.t)
    );

    // keys
    assert_eq!(src("keys", "nav.ask"), "org_mandatory");
    assert_eq!(e["keys"]["value"]["nav.vault"], "mod+3");
    assert_eq!(src("keys", "nav.vault"), "personal");
    assert_eq!(src("keys", "thread.new"), "personal");
    assert_eq!(e["keys"]["value"]["sidebar.toggle"], "mod+b");
    assert_eq!(src("keys", "sidebar.toggle"), "team");
    assert_eq!(src("keys", "evidence.toggle"), "org");
    assert_eq!(e["keys"]["value"]["composer.focus"], "/");
    assert_eq!(src("keys", "composer.focus"), "default");

    // theme (merged by `group.token`, returned nested)
    assert_eq!(src("theme", "light.accent"), "org_mandatory");
    assert_eq!(src("theme", "light.bg"), "personal");
    assert_eq!(src("theme", "light.surface"), "team");
    assert_eq!(src("theme", "light.text"), "org");
    assert_eq!(src("theme", "dark.accent"), "personal");
    assert_eq!(src("theme", "dark.bg"), "team");
    assert_eq!(src("theme", "theme.radius"), "org");
    assert_eq!(
        e["theme"]["value"],
        json!({
            "light": {"accent": "#111111", "bg": "#222223", "surface": "#333334", "text": "#444445"},
            "dark": {"accent": "#222224", "bg": "#333336"},
            "theme": {"radius": "4px"},
        })
    );

    // layout: whole, from the highest source, one source at a time
    let size = |e: &Value| e["layout"]["value"]["root"]["children"][0]["size"].clone();
    assert_eq!(size(&e), 100);
    assert_eq!(e["layout"]["from"]["source"], "org_mandatory");
    assert!(e["layout"]["rule"].as_str().unwrap().contains("whole"));
    let mut expect = [("personal", 200), ("team", 300), ("org", 400)].into_iter();
    // Remove the winner each time: mandatory, personal, then turn the team copy off.
    let r = w
        .delete(&format!("/v1/custom/items/{}", iid(40)), admin)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let (s, n) = expect.next().unwrap();
    let e = effective(w, ann).await;
    assert_eq!(
        (e["layout"]["from"]["source"].as_str().unwrap(), size(&e)),
        (s, json!(n))
    );
    let r = w
        .delete(&format!("/v1/custom/items/{}", iid(42)), ann)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let (s, n) = expect.next().unwrap();
    let e = effective(w, ann).await;
    assert_eq!(
        (e["layout"]["from"]["source"].as_str().unwrap(), size(&e)),
        (s, json!(n))
    );
    let team_copy = e["layout"]["from"]["item"].as_str().unwrap().to_owned();
    let r = w
        .post(
            &format!("/v1/custom/items/{team_copy}/disable"),
            ann,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let (s, n) = expect.next().unwrap();
    let e = effective(w, ann).await;
    assert_eq!(
        (e["layout"]["from"]["source"].as_str().unwrap(), size(&e)),
        (s, json!(n))
    );
    w.delete(&format!("/v1/custom/items/{}", iid(41)), admin)
        .await;
    let e = effective(w, ann).await;
    assert_eq!(e["layout"]["value"], Value::Null);
    assert_eq!(e["layout"]["from"]["source"], "default");

    // Someone who turned nothing on and has nothing of their own sees the org items only.
    let dan = effective(w, c.dan.1.as_str()).await;
    assert_eq!(
        dan["settings"]["from"]["text_size"]["source"],
        "org_mandatory"
    );
    assert_eq!(dan["settings"]["from"]["density"]["source"], "org");
    assert_eq!(dan["keys"]["from"]["sidebar.toggle"]["source"], "org");
    assert!(dan["keys"]["from"].get("thread.new").is_none());
}

// ------------------------------------------------------------------ validation

#[tokio::test]
async fn refusals_are_422_and_point_at_the_offending_path() {
    let c = cast().await;
    let (w, ann) = (&c.w, c.ann.1.as_str());
    let huge = "x".repeat(70_000);
    let cases: Vec<(&str, &str, Value, &str)> = vec![
        // unknown field
        (
            "settings",
            "n",
            json!({"no_such_setting": 1}),
            "/content/no_such_setting",
        ),
        (
            "theme",
            "n",
            json!({"light": {"accent": "#fff", "nope": "#000"}}),
            "/content/light/nope",
        ),
        ("theme", "n", json!({"sparkle": {}}), "/content/sparkle"),
        (
            "layout",
            "n",
            json!({"root": {"id": "main", "bogus": 1}}),
            "/content/root/bogus",
        ),
        (
            "layout",
            "n",
            json!({"root": {"id": "main"}, "extra": 1}),
            "/content/extra",
        ),
        // unknown id
        (
            "keys",
            "n",
            json!({"nav.nowhere": "mod+k"}),
            "/content/nav.nowhere",
        ),
        (
            "layout",
            "n",
            json!({"root": {"id": "main", "children": [{"id": "nowhere"}]}}),
            "/content/root/children/0/id",
        ),
        (
            "theme",
            "n",
            json!({"light": {"glow": "#fff"}}),
            "/content/light/glow",
        ),
        // oversized
        (
            "settings",
            "n",
            json!({"text_size": "small", "pad": huge}),
            "/content",
        ),
        // markup
        (
            "theme",
            "n",
            json!({"theme": {"font-sans": "<b>x</b>"}}),
            "/content/theme/font-sans",
        ),
        (
            "keys",
            "n",
            json!({"nav.ask": "<script>"}),
            "/content/nav.ask",
        ),
        (
            "settings",
            "n",
            json!({"theme_mode": "<img src=x onerror=1>"}),
            "/content/theme_mode",
        ),
        ("settings", "<b>bad</b>", json!({}), "/name"),
        // javascript:
        (
            "theme",
            "n",
            json!({"theme": {"font-mono": "JavaScript:alert(1)"}}),
            "/content/theme/font-mono",
        ),
        (
            "settings",
            "n",
            json!({"start_screen": "javascript:alert(1)"}),
            "/content/start_screen",
        ),
        // url(
        (
            "theme",
            "n",
            json!({"light": {"bg": "url(https://evil.example/x.png)"}}),
            "/content/light/bg",
        ),
        (
            "theme",
            "n",
            json!({"theme": {"font-sans": "URL (x)"}}),
            "/content/theme/font-sans",
        ),
        // other shapes that are not allowed
        (
            "theme",
            "n",
            json!({"light": {"accent": "red"}}),
            "/content/light/accent",
        ),
        (
            "theme",
            "n",
            json!({"light": {"accent": "https://evil.example"}}),
            "/content/light/accent",
        ),
        (
            "settings",
            "n",
            json!({"ui_scale_percent": 1.5}),
            "/content/ui_scale_percent",
        ),
        (
            "settings",
            "n",
            json!({"ui_scale_percent": 500}),
            "/content/ui_scale_percent",
        ),
        (
            "settings",
            "n",
            json!({"sidebar_collapsed": "yes"}),
            "/content/sidebar_collapsed",
        ),
        (
            "keys",
            "n",
            json!({"nav.ask": "mod+nonsense"}),
            "/content/nav.ask",
        ),
        (
            "keys",
            "n",
            json!({"nav.ask": "mod+k", "nav.vault": "mod+k"}),
            "/content/nav.vault",
        ),
        (
            "layout",
            "n",
            json!({"root": {"id": "ask", "children": [{"id": "sidebar"}]}}),
            "/content/root/children",
        ),
        (
            "layout",
            "n",
            json!({"root": {"id": "main", "size": 100000}}),
            "/content/root/size",
        ),
        (
            "layout",
            "n",
            json!({"root": {"id": "main", "children": [{"id": "sidebar"}, {"id": "sidebar"}]}}),
            "/content/root/children/1/id",
        ),
    ];
    for (i, (kind, name, content, path)) in cases.into_iter().enumerate() {
        let r = w
            .put(
                &format!("/v1/custom/items/{}", iid(900 + i as u128)),
                ann,
                body(kind, name, "personal", content.clone()),
            )
            .await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "case {i} {content}: {}",
            r.text()
        );
        let j = r.json();
        assert_eq!(j["code"], "invalid_item", "case {i}");
        assert_eq!(j["details"]["path"], path, "case {i}: {}", r.text());
    }
    // A bad body shape, kind, scope and a team scope on PUT.
    for (b, path) in [
        (
            json!({"kind": "code", "name": "n", "scope": "personal", "content": {}}),
            "/kind",
        ),
        (
            json!({"kind": "keys", "name": "n", "scope": "team:abc", "content": {}}),
            "/scope",
        ),
        (
            json!({"kind": "keys", "name": "n", "scope": format!("team:{}", c.t), "content": {}}),
            "/scope",
        ),
        (
            json!({"kind": "keys", "name": "n", "scope": "personal", "content": {}, "extra": 1}),
            "/extra",
        ),
        (
            json!({"kind": "keys", "name": "n", "scope": "personal"}),
            "/content",
        ),
        (
            json!({"kind": "keys", "name": "n", "scope": "personal", "content": {}, "mandatory": true}),
            "/mandatory",
        ),
    ] {
        let r = w
            .put(&format!("/v1/custom/items/{}", iid(990)), ann, b.clone())
            .await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{b}: {}",
            r.text()
        );
        assert_eq!(r.json()["details"]["path"], path, "{b}");
    }
    // Nothing was stored.
    let list = w.get("/v1/custom/items", ann).await.json();
    assert_eq!(list["items"], json!([]));
    // A markup key never comes back in a pointer.
    let r = w
        .put(
            &format!("/v1/custom/items/{}", iid(991)),
            ann,
            body(
                "settings",
                "n",
                "personal",
                json!({"<script>alert(1)</script>": 1}),
            ),
        )
        .await;
    assert!(!r.text().contains('<'), "{}", r.text());
}

// ------------------------------------------------------------------ privacy

#[tokio::test]
async fn other_peoples_other_teams_and_other_tenants_items_are_404() {
    let c = cast().await;
    let w = &c.w;
    let (ann, bob, oz, admin) = (
        c.ann.1.as_str(),
        c.bob.1.as_str(),
        c.outsider.1.as_str(),
        c.f.admin_token.as_str(),
    );
    let mine = iid(1);
    create(
        w,
        ann,
        &mine,
        body(
            "settings",
            "mine",
            "personal",
            json!({"density": "compact"}),
        ),
    )
    .await;

    // Another person, and even the tenant admin, cannot see, change, remove, share or turn on
    // someone's personal item; each answer is the one for a missing id.
    let missing = w.get(&format!("/v1/custom/items/{}", iid(777)), bob).await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    for who in [bob, admin] {
        let uri = format!("/v1/custom/items/{mine}");
        let r = w.get(&uri, who).await;
        assert_eq!(
            (r.status, r.json()),
            (StatusCode::NOT_FOUND, missing.json())
        );
        let r = replace(
            w,
            who,
            &mine,
            1,
            body("settings", "mine", "personal", json!({})),
        )
        .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
        let r = w
            .put(&uri, who, body("settings", "mine", "personal", json!({})))
            .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
        assert_eq!(w.delete(&uri, who).await.status, StatusCode::NOT_FOUND);
        assert_eq!(
            share(w, who, &mine, c.t).await.status,
            StatusCode::NOT_FOUND
        );
        let r = w.post(&format!("{uri}/enable"), who, json!({})).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
        let list = w.get("/v1/custom/items", who).await.json();
        assert_eq!(list["items"], json!([]));
    }
    // It is still there, version 1, untouched.
    let r = w.get(&format!("/v1/custom/items/{mine}"), ann).await.json();
    assert_eq!(
        (r["version"].as_u64(), &r["content"]),
        (Some(1), &json!({"density": "compact"}))
    );

    // A team's item is invisible to people outside the team.
    let shared = share(w, ann, &mine, c.t).await.json();
    let copy = shared["id"].as_str().unwrap().to_owned();
    for uri in [format!("/v1/custom/items/{copy}")] {
        assert_eq!(w.get(&uri, oz).await.status, StatusCode::NOT_FOUND);
        assert_eq!(w.delete(&uri, oz).await.status, StatusCode::NOT_FOUND);
        let r = w.post(&format!("{uri}/enable"), oz, json!({})).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
    }
    assert_eq!(
        w.get("/v1/custom/items", oz).await.json()["items"],
        json!([])
    );
    assert_eq!(
        w.get(&format!("/v1/custom/items?scope=team:{}", c.t), oz)
            .await
            .json()["items"],
        json!([])
    );
    assert_eq!(
        w.get(&format!("/v1/custom/items/{copy}"), bob).await.status,
        StatusCode::OK
    );
    let e = effective(w, oz).await;
    assert!(!e.to_string().contains(&copy));

    // Another tenant: the same ids reach nothing, and the same ids can be used there.
    let other = w.tenant("globex").await;
    for id in [&mine, &copy] {
        let r = w
            .get(&format!("/v1/custom/items/{id}"), &other.admin_token)
            .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
        let r = w
            .delete(&format!("/v1/custom/items/{id}"), &other.admin_token)
            .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
    }
    assert_eq!(
        w.get("/v1/custom/items", &other.admin_token).await.json()["items"],
        json!([])
    );
    let r = w
        .put(
            &format!("/v1/custom/items/{mine}"),
            &other.admin_token,
            body(
                "settings",
                "theirs",
                "personal",
                json!({"density": "comfortable"}),
            ),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED);
    let back = w.get(&format!("/v1/custom/items/{mine}"), ann).await.json();
    assert_eq!(back["name"], "mine");
    assert_eq!(back["content"], json!({"density": "compact"}));
    // A team id of another tenant is not a team the caller is in.
    let r = share(w, ann, &mine, TeamId::from_uuid(Uuid::from_u128(0xdead))).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

// ------------------------------------------------------------------ sharing

#[tokio::test]
async fn sharing_pins_the_version_and_each_member_chooses() {
    let c = cast().await;
    let w = &c.w;
    let (ann, bob, dan, lea, oz, admin) = (
        c.ann.1.as_str(),
        c.bob.1.as_str(),
        c.dan.1.as_str(),
        c.lead.1.as_str(),
        c.outsider.1.as_str(),
        c.f.admin_token.as_str(),
    );
    let id = iid(1);
    create(
        w,
        ann,
        &id,
        body(
            "theme",
            "Ocean",
            "personal",
            json!({"light": {"accent": "#0A8A2E"}}),
        ),
    )
    .await;

    // Only the author, only to a team they are in.
    assert_eq!(share(w, bob, &id, c.t).await.status, StatusCode::NOT_FOUND);
    let u = share(w, oz, &id, c.t).await;
    assert_eq!(u.status, StatusCode::NOT_FOUND);
    let r = share(w, ann, &id, TeamId::from_uuid(Uuid::from_u128(0x7ea0_0002))).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.json()["code"], "not_in_team");
    assert_eq!(
        share(w, ann, &iid(555), c.t).await.status,
        StatusCode::NOT_FOUND
    );

    let copy = share(w, ann, &id, c.t).await;
    assert_eq!(copy.status, StatusCode::CREATED, "{}", copy.text());
    let copy = copy.json();
    let cid = copy["id"].as_str().unwrap().to_owned();
    assert_eq!(copy["scope"], format!("team:{}", c.t));
    assert_eq!(copy["author"], json!(c.ann.0));
    assert_eq!(copy["shared_from"], json!({"item": id, "version": 1}));
    assert_ne!(cid, id);
    assert_eq!(copy["content"], json!({"light": {"accent": "#0A8A2E"}}));

    // Pinned: editing the personal item leaves the copy at the version that was shared.
    let r = replace(
        w,
        ann,
        &id,
        1,
        body(
            "theme",
            "Ocean",
            "personal",
            json!({"light": {"accent": "#D6336C"}}),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let pinned = w.get(&format!("/v1/custom/items/{cid}"), bob).await.json();
    assert_eq!(pinned["content"], json!({"light": {"accent": "#0A8A2E"}}));
    assert_eq!(pinned["version"], 1);
    assert_eq!(pinned["enabled"], false);

    // Off until a member turns it on, and each member decides for themselves.
    for who in [bob, dan] {
        assert_eq!(effective(w, who).await["theme"]["value"], json!({}));
    }
    let on = w
        .post(&format!("/v1/custom/items/{cid}/enable"), bob, json!({}))
        .await;
    assert_eq!(
        (on.status, on.json()["enabled"].clone()),
        (StatusCode::OK, json!(true))
    );
    assert_eq!(
        effective(w, bob).await["theme"]["value"]["light"]["accent"],
        "#0A8A2E"
    );
    assert_eq!(effective(w, dan).await["theme"]["value"], json!({}));
    assert_eq!(
        w.get(&format!("/v1/custom/items/{cid}"), bob).await.json()["enabled"],
        true
    );
    assert_eq!(
        w.get(&format!("/v1/custom/items/{cid}"), dan).await.json()["enabled"],
        false
    );
    // Idempotent, and a disable undoes it.
    assert_eq!(
        w.post(&format!("/v1/custom/items/{cid}/enable"), bob, json!({}))
            .await
            .status,
        StatusCode::OK
    );
    let off = w
        .post(&format!("/v1/custom/items/{cid}/disable"), bob, json!({}))
        .await;
    assert_eq!(off.json()["enabled"], false);
    assert_eq!(effective(w, bob).await["theme"]["value"], json!({}));
    assert_eq!(
        w.post(&format!("/v1/custom/items/{cid}/disable"), bob, json!({}))
            .await
            .status,
        StatusCode::OK
    );

    // Sharing again moves the same copy to the new version; choices stay.
    w.post(&format!("/v1/custom/items/{cid}/enable"), dan, json!({}))
        .await;
    let again = share(w, ann, &id, c.t).await;
    assert_eq!(again.status, StatusCode::OK);
    let again = again.json();
    assert_eq!(
        (again["id"].as_str().unwrap(), again["version"].clone()),
        (cid.as_str(), json!(2))
    );
    assert_eq!(again["shared_from"], json!({"item": id, "version": 2}));
    assert_eq!(
        effective(w, dan).await["theme"]["value"]["light"]["accent"],
        "#D6336C"
    );
    // Not a list of two: one copy per source and team.
    let teamed = w
        .get("/v1/custom/items?scope=team&kind=theme", dan)
        .await
        .json();
    assert_eq!(teamed["items"].as_array().unwrap().len(), 1);
    // The copy is not shareable again, nor is a team item turned on by a personal route.
    assert_eq!(share(w, ann, &cid, c.t).await.status, StatusCode::CONFLICT);
    let r = w
        .post(&format!("/v1/custom/items/{id}/enable"), ann, json!({}))
        .await;
    assert_eq!(
        (r.status, r.json()["code"].clone()),
        (StatusCode::CONFLICT, json!("not_team_item"))
    );

    // Org items: members cannot write them; mandatory ones cannot be turned off.
    let org = iid(50);
    let r = w
        .put(
            &format!("/v1/custom/items/{org}"),
            ann,
            body("keys", "o", "org", json!({})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w
        .put(
            &format!("/v1/custom/items/{org}"),
            lea,
            body("keys", "o", "org", json!({})),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::FORBIDDEN,
        "a team lead is not a tenant admin"
    );
    create(
        w,
        admin,
        &org,
        mandatory_body("keys", "Mandatory keys", json!({"nav.ask": "mod+1"})),
    )
    .await;
    let r = w
        .post(&format!("/v1/custom/items/{org}/disable"), ann, json!({}))
        .await;
    assert_eq!(
        (r.status, r.json()["code"].clone()),
        (StatusCode::CONFLICT, json!("mandatory"))
    );
    assert_eq!(
        w.post(&format!("/v1/custom/items/{org}/enable"), ann, json!({}))
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        effective(w, ann).await["keys"]["from"]["nav.ask"]["source"],
        "org_mandatory"
    );
    // A non-mandatory org item is a default, not a choice.
    let dflt = iid(51);
    create(
        w,
        admin,
        &dflt,
        body("keys", "d", "org", json!({"nav.vault": "mod+2"})),
    )
    .await;
    assert_eq!(
        w.post(&format!("/v1/custom/items/{dflt}/disable"), ann, json!({}))
            .await
            .status,
        StatusCode::CONFLICT
    );
    // Members cannot change or remove org items, and org writes need the item's version.
    assert_eq!(
        w.delete(&format!("/v1/custom/items/{org}"), ann)
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    let r = replace(w, ann, &org, 1, body("keys", "o", "org", json!({}))).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(
        w.put(
            &format!("/v1/custom/items/{org}"),
            admin,
            body("keys", "o", "org", json!({}))
        )
        .await
        .status,
        StatusCode::PRECONDITION_REQUIRED
    );
    // The mandatory flag can be taken off by an admin, and then members may choose... nothing:
    // it is an ordinary default.
    let r = replace(
        w,
        admin,
        &org,
        1,
        body("keys", "Mandatory keys", "org", json!({"nav.ask": "mod+1"})),
    )
    .await;
    assert_eq!(
        (r.status, r.json()["mandatory"].clone()),
        (StatusCode::OK, json!(false))
    );

    // Removing a team copy: its author, a lead of the team or an admin; not another member.
    assert_eq!(
        w.delete(&format!("/v1/custom/items/{cid}"), dan)
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.delete(&format!("/v1/custom/items/{cid}"), lea)
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        w.get(&format!("/v1/custom/items/{cid}"), dan).await.status,
        StatusCode::NOT_FOUND
    );
    // Dan's choice went with it: sharing again makes a copy that starts off.
    let copy2 = share(w, ann, &id, c.t).await.json();
    assert_eq!(copy2["version"], 1);
    assert_eq!(
        w.get(
            &format!("/v1/custom/items/{}", copy2["id"].as_str().unwrap()),
            dan
        )
        .await
        .json()["enabled"],
        false
    );
    assert_eq!(
        w.delete(
            &format!("/v1/custom/items/{}", copy2["id"].as_str().unwrap()),
            admin
        )
        .await
        .status,
        StatusCode::OK
    );
    let copy3 = share(w, ann, &id, c.t).await.json();
    assert_eq!(
        w.delete(
            &format!("/v1/custom/items/{}", copy3["id"].as_str().unwrap()),
            ann
        )
        .await
        .status,
        StatusCode::OK
    );
    // A personal item may only be removed by its author, and the copy was pinned.
    assert_eq!(
        w.delete(&format!("/v1/custom/items/{id}"), ann)
            .await
            .status,
        StatusCode::OK
    );
}

// ------------------------------------------------------------------ If-Match and the hash

fn sha(content: &Value) -> String {
    // The documented rule: compact JSON with object keys sorted (these contents are flat).
    let sorted: std::collections::BTreeMap<_, _> = content.as_object().unwrap().iter().collect();
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_string(&sorted).unwrap().as_bytes())
    )
}

#[tokio::test]
async fn if_match_versions_and_the_hash() {
    let c = cast().await;
    let (w, ann) = (&c.w, c.ann.1.as_str());
    let id = iid(1);
    let uri = format!("/v1/custom/items/{id}");
    let v1 = json!({"text_size": "small", "density": "compact"});

    // Create: version 1; a version on a missing item is a mismatch.
    let r = replace(
        w,
        ann,
        &id,
        1,
        body("settings", "s", "personal", v1.clone()),
    )
    .await;
    assert_eq!(
        (r.status, r.json()["code"].clone()),
        (StatusCode::PRECONDITION_FAILED, json!("version_mismatch"))
    );
    let made = create(w, ann, &id, body("settings", "s", "personal", v1.clone())).await;
    assert_eq!(made["version"], 1);
    assert_eq!(made["content_sha256"], sha(&v1));
    assert_eq!(made["mandatory"], false);

    // Update needs If-Match.
    let r = w
        .put(
            &uri,
            ann,
            body("settings", "s", "personal", json!({"text_size": "large"})),
        )
        .await;
    assert_eq!(
        (r.status, r.json()["code"].clone()),
        (
            StatusCode::PRECONDITION_REQUIRED,
            json!("if_match_required")
        )
    );
    // A stale or wrong version is 412, and says what is current.
    let r = replace(
        w,
        ann,
        &id,
        7,
        body("settings", "s", "personal", json!({"text_size": "large"})),
    )
    .await;
    assert_eq!(r.status, StatusCode::PRECONDITION_FAILED);
    assert_eq!(r.json()["details"]["current_version"], 1);
    let r = replace(
        w,
        ann,
        &id,
        0,
        body("settings", "s", "personal", json!({"text_size": "large"})),
    )
    .await;
    assert_eq!(r.status, StatusCode::PRECONDITION_FAILED);
    // The right version: next version, new hash, and the stored item reads back the same.
    let v2 = json!({"text_size": "large"});
    let r = replace(
        w,
        ann,
        &id,
        1,
        body("settings", "s2", "personal", v2.clone()),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let j = r.json();
    assert_eq!(
        (j["version"].clone(), j["name"].clone()),
        (json!(2), json!("s2"))
    );
    assert_eq!(j["content_sha256"], sha(&v2));
    assert_ne!(j["content_sha256"], made["content_sha256"]);
    // The first version is now stale.
    let r = replace(
        w,
        ann,
        &id,
        1,
        body("settings", "s3", "personal", v1.clone()),
    )
    .await;
    assert_eq!(r.status, StatusCode::PRECONDITION_FAILED);
    assert_eq!(r.json()["details"]["current_version"], 2);
    let got = w.get(&uri, ann).await.json();
    assert_eq!(
        (got["version"].clone(), got["content_sha256"].clone()),
        (json!(2), json!(sha(&v2)))
    );
    // Key order does not change the hash.
    let r = replace(
        w,
        ann,
        &id,
        2,
        body(
            "settings",
            "s2",
            "personal",
            json!({"density": "compact", "text_size": "small"}),
        ),
    )
    .await;
    assert_eq!(r.json()["content_sha256"], sha(&v1));
    // The quoted form of the header works, and a version that is not a number is refused.
    let r = call(
        w,
        Method::PUT,
        &uri,
        ann,
        Some(body("settings", "s2", "personal", v1.clone())),
        &[("if-match", "\"3\"")],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let r = call(
        w,
        Method::PUT,
        &uri,
        ann,
        Some(body("settings", "s2", "personal", v1.clone())),
        &[("if-match", "abc")],
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    // Kind and scope never change.
    let r = replace(w, ann, &id, 4, body("keys", "s2", "personal", json!({}))).await;
    assert_eq!(
        (r.status, r.json()["code"].clone()),
        (StatusCode::CONFLICT, json!("scope_or_kind_changed"))
    );
    // The listing has no content; the hash is there.
    let list = w
        .get("/v1/custom/items?kind=settings&scope=personal", ann)
        .await
        .json();
    assert_eq!(list["items"][0]["content_sha256"], sha(&v1));
    assert!(list["items"][0].get("content").is_none());
    assert_eq!(
        w.get("/v1/custom/items?kind=bogus", ann).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        w.get("/v1/custom/items?scope=bogus", ann).await.status,
        StatusCode::BAD_REQUEST
    );
}

// ------------------------------------------------------------------ the ledger

#[tokio::test]
async fn sharing_org_and_mandatory_changes_are_in_the_ledger_without_content() {
    let c = cast().await;
    let w = &c.w;
    let (ann, admin) = (c.ann.1.as_str(), c.f.admin_token.as_str());
    let secret_colour = "#5E1A7C";
    let secret_name = "Sentinel Palette 77";

    let pid = iid(1);
    create(
        w,
        ann,
        &pid,
        body(
            "theme",
            secret_name,
            "personal",
            json!({"light": {"accent": secret_colour}}),
        ),
    )
    .await;
    let copy = share(w, ann, &pid, c.t).await.json();
    let oid = iid(2);
    let org = create(
        w,
        admin,
        &oid,
        mandatory_body(
            "theme",
            secret_name,
            json!({"light": {"accent": secret_colour}}),
        ),
    )
    .await;
    let r = replace(w, admin, &oid, 1, json!({"kind": "theme", "name": secret_name, "scope": "org", "content": {"light": {"accent": secret_colour}}})).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        w.delete(
            &format!("/v1/custom/items/{}", copy["id"].as_str().unwrap()),
            ann
        )
        .await
        .status,
        StatusCode::OK
    );
    assert_eq!(
        w.delete(&format!("/v1/custom/items/{oid}"), admin)
            .await
            .status,
        StatusCode::OK
    );

    let r = w.get("/v1/audit?limit=1000", admin).await;
    assert_eq!(r.status, StatusCode::OK);
    let text = r.text();
    assert!(
        !text.contains(secret_colour) && !text.contains(secret_name),
        "content in the ledger"
    );
    let lines: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let mut messages: Vec<(String, Value)> = lines
        .iter()
        .filter_map(|l| {
            Some((
                l["message"]
                    .as_str()?
                    .strip_prefix("audit: custom_")?
                    .to_owned(),
                l["actor"].clone(),
            ))
        })
        .collect();
    messages.reverse();
    let kinds: Vec<&str> = messages
        .iter()
        .map(|(m, _)| m.split_whitespace().next().unwrap())
        .collect();
    assert_eq!(
        kinds,
        ["share", "org_put", "org_put", "team_remove", "org_delete"]
    );
    // Who, item id, version, hash, scope.
    let (share_line, share_actor) = &messages[0];
    assert!(share_line.contains(&format!("item={}", copy["id"].as_str().unwrap())));
    assert!(share_line.contains("version=1"));
    assert!(share_line.contains(&format!(
        "sha256={}",
        copy["content_sha256"].as_str().unwrap()
    )));
    assert!(share_line.contains(&format!("scope=team:{}", c.t)));
    assert!(
        share_actor.to_string().contains(&c.ann.0.to_string()),
        "{share_actor}"
    );
    // Creating a mandatory org item also records the mandatory change; the second put, which
    // leaves the flag off, records both too because the flag changed to false.
    assert!(messages[1].0.contains("custom_mandatory_change"));
    assert!(messages[1].0.contains(&format!("item={oid}")));
    assert!(messages[1].0.contains(&format!(
        "sha256={}",
        org["content_sha256"].as_str().unwrap()
    )));
    assert!(messages[1].0.contains("scope=org"));
    assert!(messages[2].0.contains("version=2"));
    assert!(messages[2].0.contains("mandatory_change"));
    // Deleting the (now non-mandatory) org item is one entry.
    assert!(!messages[4].0.contains("mandatory_change"));

    // Personal edits write nothing to the ledger.
    let before = messages.len();
    let r = replace(
        w,
        ann,
        &pid,
        1,
        body(
            "theme",
            "n",
            "personal",
            json!({"light": {"accent": "#000000"}}),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    let after = w.get("/v1/audit?limit=1000", admin).await.text();
    assert_eq!(after.matches("audit: custom_").count(), before);
}

// ------------------------------------------------------------------ a bad item never breaks the app

/// The stored shape (see `crates/api/AGENTS.md`), written straight to the graph, as a schema
/// change would leave it.
async fn inject(
    w: &World,
    f: &Fixture,
    id: &str,
    kind: &str,
    scope: &str,
    author: PersonId,
    content: Value,
) {
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let sys = rt.system_ctx();
    let mut props = std::collections::BTreeMap::new();
    props.insert("kind".to_owned(), json!(kind));
    props.insert("name".to_owned(), json!("legacy"));
    props.insert("scope".to_owned(), json!(scope));
    props.insert("author".to_owned(), json!(author));
    props.insert("version".to_owned(), json!(3));
    props.insert("content".to_owned(), content);
    props.insert("content_sha256".to_owned(), json!("0".repeat(64)));
    props.insert("mandatory".to_owned(), json!(false));
    props.insert(
        "updated_at".to_owned(),
        json!("2026-01-01T00:00:00.000000000Z"),
    );
    props.insert("source_item".to_owned(), Value::Null);
    props.insert("source_version".to_owned(), Value::Null);
    let node = Node {
        id: NodeId::from_uuid(id.parse().unwrap()),
        ty: TypeName::new(ko_api::ITEM_TYPE),
        props,
        labels: LabelSet::from_labels([Label::new("internal").unwrap()]),
        scopes: Default::default(),
    };
    let mut tx = rt.graph.tx(&sys, &BranchName::main()).await.unwrap();
    tx.put_node(node).unwrap();
    tx.commit_at(Cause::Human, "inject", vec![], ts())
        .await
        .unwrap();
}

#[tokio::test]
async fn a_skipped_invalid_item_does_not_fail_effective() {
    let c = cast().await;
    let (w, ann) = (&c.w, c.ann.1.as_str());
    create(
        w,
        ann,
        &iid(1),
        body("settings", "ok", "personal", json!({"density": "compact"})),
    )
    .await;
    // Items the schema no longer accepts: a removed colour token, a removed command, and one
    // that is not even an object.
    inject(
        w,
        &c.f,
        &iid(2),
        "theme",
        "personal",
        c.ann.0,
        json!({"light": {"accent": "#123456", "glow": "#ffffff"}}),
    )
    .await;
    inject(
        w,
        &c.f,
        &iid(3),
        "keys",
        "org",
        c.ann.0,
        json!({"nav.gone": "mod+k"}),
    )
    .await;
    inject(
        w,
        &c.f,
        &iid(4),
        "layout",
        "personal",
        c.ann.0,
        json!("not an object"),
    )
    .await;
    // And a node that is not an item at all.
    {
        let rt = w.rt.tenant(c.f.tenant).await.unwrap();
        let mut tx = rt
            .graph
            .tx(&rt.system_ctx(), &BranchName::main())
            .await
            .unwrap();
        tx.put_node(Node {
            id: NodeId::from_uuid(Uuid::from_u128(0xbad)),
            ty: TypeName::new(ko_api::ITEM_TYPE),
            props: Default::default(),
            labels: LabelSet::from_labels([Label::new("internal").unwrap()]),
            scopes: Default::default(),
        })
        .unwrap();
        tx.commit_at(Cause::Human, "inject", vec![], ts())
            .await
            .unwrap();
    }

    let r = w.get("/v1/custom/effective", ann).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let e = r.json();
    assert_eq!(e["settings"]["value"]["density"], "compact");
    assert_eq!(e["theme"]["value"], json!({}));
    assert_eq!(e["layout"]["value"], Value::Null);
    let skipped = e["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), 3, "{skipped:?}");
    let by_id = |id: String| skipped.iter().find(|s| s["id"] == id).unwrap();
    assert_eq!(by_id(iid(2))["path"], "/content/light/glow");
    assert_eq!(by_id(iid(3))["path"], "/content/nav.gone");
    assert_eq!(by_id(iid(4))["kind"], "layout");
    assert!(by_id(iid(2))["reason"].as_str().is_some());
    // Other people are not shown ann's skipped personal items.
    let bob = effective(w, c.bob.1.as_str()).await;
    let ids: Vec<&str> = bob["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [iid(3)]);
    // An invalid stored item cannot be shared on.
    assert_eq!(
        share(w, ann, &iid(2), c.t).await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
}

// ------------------------------------------------------------------ erasure

#[tokio::test]
async fn erasing_a_person_removes_their_items_and_authorship() {
    let c = cast().await;
    let w = &c.w;
    let (ann, bob) = (c.ann.1.as_str(), c.bob.1.as_str());
    create(
        w,
        ann,
        &iid(1),
        body(
            "settings",
            "mine",
            "personal",
            json!({"density": "compact"}),
        ),
    )
    .await;
    create(
        w,
        ann,
        &iid(2),
        body("keys", "shared", "personal", json!({"nav.ask": "mod+1"})),
    )
    .await;
    let copy = share(w, ann, &iid(2), c.t).await.json();
    let cid = copy["id"].as_str().unwrap().to_owned();
    // Ann uses a team item of Bob's.
    create(
        w,
        bob,
        &iid(3),
        body("keys", "bobs", "personal", json!({"nav.vault": "mod+2"})),
    )
    .await;
    let bobs = share(w, bob, &iid(3), c.t).await.json();
    let bid = bobs["id"].as_str().unwrap().to_owned();
    w.post(&format!("/v1/custom/items/{bid}/enable"), ann, json!({}))
        .await;
    let org = iid(4);
    create(
        w,
        &c.f.admin_token,
        &org,
        body("settings", "org", "org", json!({})),
    )
    .await;

    let rt = w.rt.tenant(c.f.tenant).await.unwrap();
    let done = erase_person_customisation(&rt, &rt.ctx(Actor::Person(c.f.admin)), c.ann.0)
        .await
        .unwrap();
    assert_eq!(
        (done.personal_items, done.unattributed, done.choices),
        (2, 1, 1)
    );
    // Both personal items (one of them the source of the shared copy) are gone for good.
    assert_eq!(
        w.get(&format!("/v1/custom/items/{}", iid(1)), ann)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        w.get(&format!("/v1/custom/items/{}", iid(2)), ann)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    // The copy others use stays, without an author; Bob's item is untouched; Ann's choice is gone.
    let kept = w.get(&format!("/v1/custom/items/{cid}"), bob).await.json();
    assert_eq!(kept["author"], Value::Null);
    assert_eq!(kept["content"], json!({"nav.ask": "mod+1"}));
    assert_eq!(
        w.get(&format!("/v1/custom/items/{bid}"), bob).await.json()["author"],
        json!(c.bob.0)
    );
    assert_eq!(
        w.get(&format!("/v1/custom/items/{bid}"), ann).await.json()["enabled"],
        false
    );
    // Erasing again finds nothing, and another tenant's person is not touched.
    let again = erase_person_customisation(&rt, &rt.ctx(Actor::Person(c.f.admin)), c.ann.0)
        .await
        .unwrap();
    assert_eq!(
        (again.personal_items, again.unattributed, again.choices),
        (0, 0, 0)
    );
    // A context of another tenant is refused.
    let other = w.tenant("globex").await;
    let ort = w.rt.tenant(other.tenant).await.unwrap();
    assert!(
        erase_person_customisation(&rt, &ort.ctx(Actor::Person(other.admin)), c.ann.0)
            .await
            .is_err()
    );
}
