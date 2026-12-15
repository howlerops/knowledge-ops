#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Spec 0208: members, invitations and admins over HTTP.
//!
//! Every rule has a test: one email one workspace, admin only, the last admin stays (demote,
//! deactivate, erase), the operator's break-glass identity is not an admin member, deactivation
//! ends sessions at once, SCIM owns what it owns, audit entries, erasure removes the email and
//! the pending links, and the first admin from the environment.

mod common;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{DateTime, Duration, Utc};
use common::*;
use http_body_util::BodyExt;
use ko_api::{
    ApiExtras, ApiState, Bootstrap, DevTokens, Identity, SignIn, bootstrap_admin, router_with,
};
use ko_auth::{ManualClock, MemoryMagicTokens, MemorySessions, RecordingMailer, SessionConfig};
use ko_control::MemorySecrets;
use ko_kernel::{Person, PersonId};
use serde_json::{Value, json};
use tower::ServiceExt;

const PUBLIC: &str = "https://ko.example";

#[derive(Clone)]
enum Cred {
    Bearer(String),
    Cookie(String),
    None,
}

struct Reply {
    status: StatusCode,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    fn code(&self) -> String {
        self.json()["code"].as_str().unwrap_or_default().to_owned()
    }
}

struct Rig {
    w: World,
    f: Fixture,
    state: ApiState,
    router: Router,
    clock: ManualClock,
    mailer: RecordingMailer,
    links: MemoryMagicTokens,
    tokens: DevTokens,
    /// The operator's break-glass token (the fixture's admin person).
    op: Cred,
}

fn t0() -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000, 0).unwrap()
}

async fn rig() -> Rig {
    rig_with(WorldOptions::default()).await
}

async fn rig_with(options: WorldOptions) -> Rig {
    let w = World::with_options(options);
    let f = w.tenant("alpha").await;
    let clock = ManualClock::new(t0());
    let tokens = DevTokens::new();
    tokens.insert_break_glass(
        "op-token",
        Identity {
            tenant: f.tenant,
            person: f.admin,
        },
    );
    let mailer = RecordingMailer::new();
    let links = MemoryMagicTokens::new();
    let auth = SignIn::new(w.rt.clone(), Arc::new(MemorySecrets::new()))
        .unwrap()
        .with_public_url(PUBLIC)
        .unwrap()
        .with_clock(Arc::new(clock.clone()))
        .with_sessions(Arc::new(MemorySessions::new(
            Arc::new(clock.clone()),
            SessionConfig::default(),
        )))
        .with_magic_tokens(Arc::new(links.clone()))
        .with_mailer(Arc::new(mailer.clone()))
        .with_start_floor(std::time::Duration::ZERO)
        .wrap(Some(Arc::new(tokens.clone())));
    let state = ApiState {
        runtime: w.rt.clone(),
        auth,
        worker_inline: true,
    };
    let router = router_with(state.clone(), ApiExtras::default());
    Rig {
        w,
        f,
        state,
        router,
        clock,
        mailer,
        links,
        tokens,
        op: Cred::Bearer("op-token".to_owned()),
    }
}

impl Rig {
    async fn call(&self, cred: &Cred, method: &str, uri: &str, body: Option<Value>) -> Reply {
        let mut b = Request::builder().method(method).uri(uri);
        match cred {
            Cred::Bearer(t) => b = b.header(header::AUTHORIZATION, format!("Bearer {t}")),
            Cred::Cookie(c) => {
                b = b
                    .header(header::COOKIE, format!("ko_session={c}"))
                    .header("x-requested-with", "ko")
                    .header(header::ORIGIN, PUBLIC)
                    .header(header::HOST, "ko.example");
            }
            Cred::None => {}
        }
        let body = match body {
            Some(v) => {
                b = b.header(header::CONTENT_TYPE, "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let r = self
            .router
            .clone()
            .oneshot(b.body(body).unwrap())
            .await
            .unwrap();
        let status = r.status();
        let body = r.into_body().collect().await.unwrap().to_bytes().to_vec();
        Reply { status, body }
    }

    async fn invite(&self, email: &str, admin: bool) -> PersonId {
        let r = self
            .call(
                &self.op,
                "POST",
                "/v1/members",
                Some(json!({ "email": email, "admin": admin })),
            )
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
        r.json()["member"]["id"].as_str().unwrap().parse().unwrap()
    }

    /// Signs the member in through an admin-made link and returns their session cookie.
    async fn session_of(&self, id: PersonId) -> Cred {
        let link = self
            .call(
                &self.op,
                "POST",
                &format!("/v1/members/{id}/signin-link"),
                None,
            )
            .await;
        assert_eq!(link.status, StatusCode::CREATED, "{}", link.text());
        let url = link.json()["url"].as_str().unwrap().to_owned();
        let token = url.split("token=").nth(1).unwrap().to_owned();
        let r = self.finish(&token).await;
        assert_eq!(r.0, StatusCode::OK);
        Cred::Cookie(r.1.expect("a session cookie"))
    }

    async fn finish(&self, token: &str) -> (StatusCode, Option<String>) {
        let req = Request::builder()
            .method("POST")
            .uri("/auth/magic/finish")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-requested-with", "ko")
            .header(header::ORIGIN, PUBLIC)
            .header(header::HOST, "ko.example")
            .body(Body::from(json!({ "token": token }).to_string()))
            .unwrap();
        let r = self.router.clone().oneshot(req).await.unwrap();
        let cookie = r
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find_map(|l| l.strip_prefix("ko_session="))
            .map(|v| v.split(';').next().unwrap().to_owned())
            .filter(|v| !v.is_empty());
        (r.status(), cookie)
    }

    async fn members(&self, cred: &Cred) -> Vec<Value> {
        let r = self.call(cred, "GET", "/v1/members", None).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        r.json()["members"].as_array().unwrap().clone()
    }

    async fn patch(&self, cred: &Cred, id: PersonId, body: Value) -> Reply {
        self.call(cred, "PATCH", &format!("/v1/members/{id}"), Some(body))
            .await
    }

    /// A token-only person in the fixture's tenant, with the given roles.
    async fn token_person(&self, name: &str, roles: &[&str]) -> (PersonId, Cred) {
        let (id, token) = self.w.member(&self.f, name, None, roles).await;
        self.tokens.insert(
            &token,
            Identity {
                tenant: self.f.tenant,
                person: id,
            },
        );
        (id, Cred::Bearer(token))
    }
}

// ------------------------------------------------------------------ invitations

#[tokio::test]
async fn an_admin_adds_a_person_by_email_on_any_domain() {
    let r = rig().await;
    let res = r
        .call(
            &r.op,
            "POST",
            "/v1/members",
            Some(json!({ "email": "  Lea.Ng@Example.com ", "name": "Lea Ng" })),
        )
        .await;
    assert_eq!(res.status, StatusCode::CREATED, "{}", res.text());
    let m = &res.json()["member"];
    assert_eq!(m["email"], "lea.ng@example.com", "normalised");
    assert_eq!(m["name"], "Lea Ng");
    assert_eq!(m["admin"], false);
    assert_eq!(m["active"], true);
    assert_eq!(m["pending"], true, "added and not signed in yet");
    assert_eq!(m["last_sign_in"], Value::Null);
    assert_eq!(m["invited_by"], json!(r.f.admin));
    assert_eq!(res.json()["link_sent"], false);

    // The list has the same row, with every documented field.
    let list = r.members(&r.op).await;
    let row = list
        .iter()
        .find(|x| x["email"] == "lea.ng@example.com")
        .unwrap();
    for field in [
        "id",
        "name",
        "email",
        "admin",
        "active",
        "last_sign_in",
        "invited_by",
        "pending",
    ] {
        assert!(row.get(field).is_some(), "{field}");
    }
    // No name: the part before the @.
    let id = r.invite("sam@example.com", false).await;
    let list = r.members(&r.op).await;
    assert_eq!(
        list.iter().find(|x| x["id"] == json!(id)).unwrap()["name"],
        "sam"
    );
}

#[tokio::test]
async fn a_member_is_in_the_tenant_with_the_member_role_and_admin_adds_the_admin_role() {
    let r = rig().await;
    let plain = r.invite("plain@example.com", false).await;
    let boss = r.invite("boss@example.com", true).await;
    for (id, admin) in [(plain, false), (boss, true)] {
        let cookie = r.session_of(id).await;
        let me = r.call(&cookie, "GET", "/v1/me", None).await.json();
        let roles: Vec<&str> = me["roles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_str().unwrap())
            .collect();
        assert!(roles.contains(&"member"), "{roles:?}");
        assert_eq!(roles.contains(&"admin"), admin, "{roles:?}");
        assert_eq!(me["tenant"]["slug"], "alpha");
    }
}

#[tokio::test]
async fn a_second_add_of_one_email_is_a_409_whatever_its_case() {
    let r = rig().await;
    r.invite("lea@example.com", false).await;
    for email in ["lea@example.com", "LEA@EXAMPLE.COM", " Lea@Example.com"] {
        let again = r
            .call(
                &r.op,
                "POST",
                "/v1/members",
                Some(json!({ "email": email })),
            )
            .await;
        assert_eq!(again.status, StatusCode::CONFLICT, "{}", again.text());
        assert_eq!(again.code(), "already_member");
    }
}

#[tokio::test]
async fn an_email_belongs_to_one_workspace_only() {
    let r = rig().await;
    // Another workspace on the same registry, with its own admin.
    let beta = r.w.tenant("beta").await;
    r.tokens.insert(
        "beta-op",
        Identity {
            tenant: beta.tenant,
            person: beta.admin,
        },
    );
    let beta_op = Cred::Bearer("beta-op".to_owned());
    let made = r
        .call(
            &r.op,
            "POST",
            "/v1/members",
            Some(json!({ "email": "shared@example.com" })),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED);
    // The other workspace cannot take it.
    let taken = r
        .call(
            &beta_op,
            "POST",
            "/v1/members",
            Some(json!({ "email": "Shared@example.com" })),
        )
        .await;
    assert_eq!(taken.status, StatusCode::CONFLICT, "{}", taken.text());
    assert_eq!(taken.code(), "email_in_use");
    // Nor an address on a domain another workspace has registered.
    let by_domain = r
        .call(
            &beta_op,
            "POST",
            "/v1/members",
            Some(json!({ "email": "someone@alpha.example" })),
        )
        .await;
    assert_eq!(by_domain.status, StatusCode::CONFLICT);
    assert_eq!(by_domain.code(), "email_in_use");
    // And the 409s changed nothing: beta lists no such person.
    assert!(
        r.members(&beta_op)
            .await
            .iter()
            .all(|m| m["email"] != "shared@example.com")
    );
}

#[tokio::test]
async fn bad_input_is_a_400() {
    let r = rig().await;
    for body in [
        json!({ "email": "nobody" }),
        json!({ "email": "a@b" }),
        json!({ "email": "a b@example.com" }),
        json!({ "email": "a@example.com", "name": "" }),
        json!({ "email": "a@example.com", "name": "x\u{0007}y" }),
        json!({ "email": "a@example.com", "name": "x".repeat(201) }),
        json!({}),
    ] {
        let res = r
            .call(&r.op, "POST", "/v1/members", Some(body.clone()))
            .await;
        assert_eq!(
            res.status,
            StatusCode::BAD_REQUEST,
            "{body}: {}",
            res.text()
        );
    }
    let id = r.invite("ok@example.com", false).await;
    let none = r.patch(&r.op, id, json!({})).await;
    assert_eq!(none.status, StatusCode::BAD_REQUEST);
    let unknown = r
        .patch(&r.op, PersonId::new(), json!({ "active": false }))
        .await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    let not_an_id = r
        .call(
            &r.op,
            "PATCH",
            "/v1/members/nope",
            Some(json!({"active": true})),
        )
        .await;
    assert_eq!(not_an_id.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn send_link_mails_the_link_when_mail_is_on() {
    let r = rig().await;
    let res = r
        .call(
            &r.op,
            "POST",
            "/v1/members",
            Some(json!({ "email": "lea@example.com", "send_link": true })),
        )
        .await;
    assert_eq!(res.status, StatusCode::CREATED);
    assert_eq!(res.json()["link_sent"], true);
    state_flush(&r).await;
    let sent = r.mailer.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].to, "lea@example.com");
    assert!(
        sent[0]
            .text
            .contains("https://ko.example/auth/magic/verify?token=")
    );
}

async fn state_flush(r: &Rig) {
    r.state.auth.sign_in().unwrap().flush_mail().await;
}

// ------------------------------------------------------------------ who may

#[tokio::test]
async fn every_member_route_is_admin_only() {
    let r = rig().await;
    let target = r.invite("lea@example.com", false).await;
    let (_, member) = r.token_person("Mia", &["member"]).await;
    let (_, lead) = r.token_person("Lou", &["lead"]).await;
    let routes: Vec<(&str, String, Option<Value>)> = vec![
        ("GET", "/v1/members".into(), None),
        (
            "POST",
            "/v1/members".into(),
            Some(json!({"email": "x@example.com"})),
        ),
        (
            "PATCH",
            format!("/v1/members/{target}"),
            Some(json!({"admin": true})),
        ),
        ("POST", format!("/v1/members/{target}/signin-link"), None),
    ];
    for cred in [&member, &lead, &Cred::None] {
        for (method, uri, body) in &routes {
            let res = r.call(cred, method, uri, body.clone()).await;
            let expect = if matches!(cred, Cred::None) {
                StatusCode::UNAUTHORIZED
            } else {
                StatusCode::FORBIDDEN
            };
            assert_eq!(res.status, expect, "{method} {uri}: {}", res.text());
        }
    }
    // Nothing happened.
    let list = r.members(&r.op).await;
    let row = list.iter().find(|m| m["id"] == json!(target)).unwrap();
    assert_eq!(row["admin"], false);
    assert!(list.iter().all(|m| m["email"] != "x@example.com"));
}

#[tokio::test]
async fn a_cookie_admin_needs_the_csrf_headers_to_change_things() {
    let r = rig().await;
    let boss = r.invite("boss@example.com", true).await;
    let cookie = r.session_of(boss).await;
    let Cred::Cookie(value) = &cookie else {
        panic!()
    };
    // A cross-site POST (no custom header) is refused before it does anything.
    let req = Request::builder()
        .method("POST")
        .uri("/v1/members")
        .header(header::COOKIE, format!("ko_session={value}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ORIGIN, "https://evil.example")
        .header(header::HOST, "ko.example")
        .body(Body::from(json!({"email": "x@example.com"}).to_string()))
        .unwrap();
    let res = r.router.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let ok = r
        .call(
            &cookie,
            "POST",
            "/v1/members",
            Some(json!({"email": "x@example.com"})),
        )
        .await;
    assert_eq!(ok.status, StatusCode::CREATED);
}

// ------------------------------------------------------------------ the last admin

#[tokio::test]
async fn the_last_active_admin_cannot_be_demoted_or_deactivated() {
    let r = rig().await;
    // The operator's break-glass person is an admin in the graph but not an admin member: the
    // one real admin below is the last.
    let boss = r.invite("boss@example.com", true).await;
    let demote = r.patch(&r.op, boss, json!({ "admin": false })).await;
    assert_eq!(demote.status, StatusCode::CONFLICT, "{}", demote.text());
    assert_eq!(demote.code(), "last_admin");
    let off = r.patch(&r.op, boss, json!({ "active": false })).await;
    assert_eq!(off.status, StatusCode::CONFLICT);
    assert_eq!(off.code(), "last_admin");
    // Both together are refused too, and nothing was half done.
    let both = r
        .patch(
            &r.op,
            boss,
            json!({ "admin": false, "active": false, "name": "Boss" }),
        )
        .await;
    assert_eq!(both.status, StatusCode::CONFLICT);
    let list = r.members(&r.op).await;
    let row = list.iter().find(|m| m["id"] == json!(boss)).unwrap();
    assert_eq!(
        (row["admin"].as_bool(), row["active"].as_bool()),
        (Some(true), Some(true))
    );
    assert_eq!(row["name"], "boss");

    // With a second admin either may go, but not both.
    let second = r.invite("second@example.com", true).await;
    let ok = r.patch(&r.op, boss, json!({ "admin": false })).await;
    assert_eq!(ok.status, StatusCode::OK, "{}", ok.text());
    assert_eq!(ok.json()["admin"], false);
    let last = r.patch(&r.op, second, json!({ "active": false })).await;
    assert_eq!(last.code(), "last_admin");
}

#[tokio::test]
async fn an_admin_cannot_remove_themselves_if_that_leaves_none_but_may_if_another_remains() {
    let r = rig().await;
    let boss = r.invite("boss@example.com", true).await;
    let cookie = r.session_of(boss).await;
    let alone = r.patch(&cookie, boss, json!({ "admin": false })).await;
    assert_eq!(alone.status, StatusCode::CONFLICT, "{}", alone.text());
    assert_eq!(alone.code(), "last_admin");
    let alone = r.patch(&cookie, boss, json!({ "active": false })).await;
    assert_eq!(alone.code(), "last_admin");

    r.invite("second@example.com", true).await;
    let ok = r.patch(&cookie, boss, json!({ "admin": false })).await;
    assert_eq!(ok.status, StatusCode::OK, "{}", ok.text());
    // They are no longer an admin: their own cookie now gets a 403 on admin routes.
    let after = r.call(&cookie, "GET", "/v1/members", None).await;
    assert_eq!(after.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_break_glass_token_is_not_an_admin_member() {
    let r = rig().await;
    // The operator is an admin by role: the routes work for them ...
    assert_eq!(
        r.call(&r.op, "GET", "/v1/members", None).await.status,
        StatusCode::OK
    );
    // ... but they do not stand in for a real admin: with one member admin, that admin is the
    // last, whatever the operator holds.
    let boss = r.invite("boss@example.com", true).await;
    let res = r.patch(&r.op, boss, json!({ "admin": false })).await;
    assert_eq!(res.code(), "last_admin");
    // And the operator's own identity cannot be demoted or deactivated through these routes.
    let rt = r.w.rt.tenant(r.f.tenant).await.unwrap();
    let ctx = rt.system_ctx();
    let view = rt.graph.view(&ctx, &ko_store::Ref::main()).await.unwrap();
    let operator: Person = view
        .record::<Person>(r.f.admin.into())
        .await
        .unwrap()
        .unwrap()
        .into_inner()
        .value;
    assert!(
        operator.email.is_none(),
        "the fixture's admin has no email: not a member row"
    );
}

#[tokio::test]
async fn a_second_normal_admin_token_counts_and_a_break_glass_one_does_not() {
    let r = rig().await;
    // A person with a plain (not break-glass) token and the admin role counts as an admin.
    let (plain_admin, _) = r.token_person("Ada Two", &["member", "admin"]).await;
    let boss = r.invite("boss@example.com", true).await;
    let ok = r.patch(&r.op, boss, json!({ "admin": false })).await;
    assert_eq!(ok.status, StatusCode::OK, "{}", ok.text());
    // Now the plain admin is the last one: erasing is refused.
    let erase = r
        .call(
            &r.op,
            "POST",
            &format!("/v1/people/{plain_admin}/erase"),
            None,
        )
        .await;
    assert_eq!(erase.status, StatusCode::CONFLICT, "{}", erase.text());
    assert_eq!(erase.code(), "last_admin");
}

// ------------------------------------------------------------------ deactivation

#[tokio::test]
async fn deactivating_ends_sessions_and_links_at_once_and_reactivating_lets_them_back() {
    let r = rig().await;
    r.invite("boss@example.com", true).await;
    let lea = r.invite("lea@example.com", false).await;
    let cookie = r.session_of(lea).await;
    assert_eq!(
        r.call(&cookie, "GET", "/v1/me", None).await.status,
        StatusCode::OK
    );
    // A link made before is spent by the deactivation too.
    let link = r
        .call(
            &r.op,
            "POST",
            &format!("/v1/members/{lea}/signin-link"),
            None,
        )
        .await;
    let token = link.json()["url"]
        .as_str()
        .unwrap()
        .split("token=")
        .nth(1)
        .unwrap()
        .to_owned();
    assert_eq!(r.links.len(), 1);

    let off = r.patch(&r.op, lea, json!({ "active": false })).await;
    assert_eq!(off.status, StatusCode::OK, "{}", off.text());
    assert_eq!(off.json()["active"], false);
    assert_eq!(
        r.call(&cookie, "GET", "/v1/me", None).await.status,
        StatusCode::UNAUTHORIZED,
        "the session ended with the deactivation"
    );
    assert!(r.links.is_empty(), "pending links are deleted");
    assert_eq!(r.finish(&token).await.0, StatusCode::GONE);
    // A deactivated person gets no new link from an admin ...
    let again = r
        .call(
            &r.op,
            "POST",
            &format!("/v1/members/{lea}/signin-link"),
            None,
        )
        .await;
    assert_eq!(again.status, StatusCode::CONFLICT);
    assert_eq!(again.code(), "member_inactive");

    // ... until reactivated.
    let on = r.patch(&r.op, lea, json!({ "active": true })).await;
    assert_eq!(on.json()["active"], true);
    r.session_of(lea).await;
}

#[tokio::test]
async fn rename_and_audit_entries_carry_ids_and_who_but_no_address() {
    let r = rig().await;
    let boss = r.invite("boss@example.com", true).await;
    let lea = r.invite("lea@example.com", false).await;
    assert_eq!(
        r.patch(&r.op, lea, json!({ "name": "Lea N." }))
            .await
            .json()["name"],
        "Lea N."
    );
    r.patch(&r.op, lea, json!({ "admin": true })).await;
    r.patch(&r.op, lea, json!({ "admin": false })).await;
    r.patch(&r.op, lea, json!({ "active": false })).await;
    r.patch(&r.op, lea, json!({ "active": true })).await;
    r.call(
        &r.op,
        "POST",
        &format!("/v1/members/{boss}/signin-link"),
        None,
    )
    .await;
    // A refused change leaves no entry.
    r.patch(&r.op, boss, json!({ "admin": false })).await;

    let ledger = r
        .call(&r.op, "GET", "/v1/audit?limit=1000", None)
        .await
        .text();
    for action in [
        "member_invited",
        "member_admin_granted",
        "member_admin_removed",
        "member_renamed",
        "member_deactivated",
        "member_reactivated",
        "member_signin_link",
    ] {
        assert!(
            ledger.contains(&format!("audit: {action}")),
            "{action} missing"
        );
    }
    assert_eq!(ledger.matches("audit: member_admin_removed").count(), 1);
    // Who did it: the operator's person id is the actor of the entries.
    assert!(ledger.contains(&r.f.admin.to_string()));
    // Addresses and tokens never reach the ledger.
    for secret in ["boss@example.com", "lea@example.com", "magic/verify"] {
        assert!(!ledger.contains(secret), "{secret} in the audit ledger");
    }
}

// ------------------------------------------------------------------ SCIM

#[tokio::test]
async fn a_scim_workspace_refuses_what_scim_owns() {
    let r = rig().await;
    let boss = r.invite("boss@example.com", true).await;
    let lea = r.invite("lea@example.com", false).await;
    let token = r
        .call(&r.op, "PUT", "/v1/settings/scim/token", None)
        .await
        .json()["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let list = r.call(&r.op, "GET", "/v1/members", None).await.json();
    assert_eq!(list["scim_managed"], true);

    for (what, res) in [
        (
            "add",
            r.call(
                &r.op,
                "POST",
                "/v1/members",
                Some(json!({ "email": "new@example.com" })),
            )
            .await,
        ),
        (
            "rename",
            r.patch(&r.op, lea, json!({ "name": "Other" })).await,
        ),
        (
            "deactivate",
            r.patch(&r.op, lea, json!({ "active": false })).await,
        ),
    ] {
        assert_eq!(res.status, StatusCode::CONFLICT, "{what}: {}", res.text());
        assert_eq!(res.code(), "scim_managed", "{what}");
    }
    // Admin granted by hand is still ours to give and take.
    let up = r.patch(&r.op, lea, json!({ "admin": true })).await;
    assert_eq!(up.status, StatusCode::OK, "{}", up.text());
    let down = r.patch(&r.op, lea, json!({ "admin": false })).await;
    assert_eq!(down.status, StatusCode::OK, "{}", down.text());

    // An admin role a SCIM group granted belongs to SCIM.
    let user = r
        .call(
            &Cred::Bearer(token.clone()),
            "POST",
            "/scim/v2/Users",
            Some(
                json!({"schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
                "userName": "grp@example.com", "displayName": "Group Admin"}),
            ),
        )
        .await;
    assert_eq!(user.status, StatusCode::CREATED, "{}", user.text());
    let uid = user.json()["id"].as_str().unwrap().to_owned();
    let group = r
        .call(
            &Cred::Bearer(token),
            "POST",
            "/scim/v2/Groups",
            Some(json!({"displayName": "Admin", "members": [{"value": uid}]})),
        )
        .await;
    assert_eq!(group.status, StatusCode::CREATED, "{}", group.text());
    let uid: PersonId = uid.parse().unwrap();
    let granted = r.members(&r.op).await;
    assert_eq!(
        granted.iter().find(|m| m["id"] == json!(uid)).unwrap()["admin"],
        true
    );
    let refuse = r.patch(&r.op, uid, json!({ "admin": false })).await;
    assert_eq!(refuse.status, StatusCode::CONFLICT, "{}", refuse.text());
    assert_eq!(refuse.code(), "scim_managed");
    let _ = boss;
}

// ------------------------------------------------------------------ admin-made links

#[tokio::test]
async fn an_admin_link_signs_one_person_in_once_and_lasts_thirty_minutes() {
    let r = rig().await;
    let lea = r.invite("lea@example.com", false).await;
    let make = || async {
        let link = r
            .call(
                &r.op,
                "POST",
                &format!("/v1/members/{lea}/signin-link"),
                None,
            )
            .await;
        assert_eq!(link.status, StatusCode::CREATED, "{}", link.text());
        let body = link.json();
        assert_eq!(body["expires_in_seconds"], 1800);
        assert_eq!(
            body["expires_at"],
            (t0() + Duration::minutes(30)).to_rfc3339().as_str()
        );
        let url = body["url"].as_str().unwrap().to_owned();
        assert!(
            url.starts_with("https://ko.example/auth/magic/verify?token="),
            "{url}"
        );
        url.split("token=").nth(1).unwrap().to_owned()
    };
    // No mail was needed and none was sent.
    let fresh = make().await;
    assert!(r.mailer.sent().is_empty());
    let (status, cookie) = r.finish(&fresh).await;
    assert_eq!(status, StatusCode::OK);
    let me = r
        .call(&Cred::Cookie(cookie.unwrap()), "GET", "/v1/me", None)
        .await
        .json();
    assert_eq!(me["display_name"], "lea");
    assert_eq!(r.finish(&fresh).await.0, StatusCode::GONE);

    // 29 minutes is in time, 30 is not.
    let in_time = make().await;
    let late = make().await;
    r.clock.advance(Duration::minutes(29));
    assert_eq!(r.finish(&in_time).await.0, StatusCode::OK);
    r.clock.advance(Duration::minutes(1));
    assert_eq!(r.finish(&late).await.0, StatusCode::GONE);

    // The member row shows the sign-in.
    let list = r.members(&r.op).await;
    let row = list.iter().find(|m| m["id"] == json!(lea)).unwrap();
    assert_eq!(row["pending"], false);
    assert!(row["last_sign_in"].is_string());
}

#[tokio::test]
async fn an_admin_link_is_for_a_known_person_and_at_most_five_live_ones() {
    let r = rig().await;
    let unknown = r
        .call(
            &r.op,
            "POST",
            &format!("/v1/members/{}/signin-link", PersonId::new()),
            None,
        )
        .await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    let lea = r.invite("lea@example.com", false).await;
    for _ in 0..5 {
        let ok = r
            .call(
                &r.op,
                "POST",
                &format!("/v1/members/{lea}/signin-link"),
                None,
            )
            .await;
        assert_eq!(ok.status, StatusCode::CREATED);
    }
    let sixth = r
        .call(
            &r.op,
            "POST",
            &format!("/v1/members/{lea}/signin-link"),
            None,
        )
        .await;
    assert_eq!(
        sixth.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{}",
        sixth.text()
    );
    assert_eq!(sixth.code(), "too_many_links");
}

// ------------------------------------------------------------------ erasure

#[tokio::test]
async fn erasing_a_person_removes_their_email_and_pending_links() {
    let r = rig_with(WorldOptions {
        vault: true,
        ..WorldOptions::default()
    })
    .await;
    r.invite("boss@example.com", true).await;
    let lea = r.invite("lea@example.com", false).await;
    let cookie = r.session_of(lea).await;
    let link = r
        .call(
            &r.op,
            "POST",
            &format!("/v1/members/{lea}/signin-link"),
            None,
        )
        .await;
    let token = link.json()["url"]
        .as_str()
        .unwrap()
        .split("token=")
        .nth(1)
        .unwrap()
        .to_owned();

    let erased = r
        .call(&r.op, "POST", &format!("/v1/people/{lea}/erase"), None)
        .await;
    assert_eq!(erased.status, StatusCode::OK, "{}", erased.text());
    assert_eq!(erased.json()["email_removed"], true);
    assert_eq!(erased.json()["signin_links_revoked"], 1);
    // Sessions and links are gone, the person is not listed, and the address is not in the graph.
    assert_ne!(
        r.call(&cookie, "GET", "/v1/me", None).await.status,
        StatusCode::OK
    );
    assert_eq!(r.finish(&token).await.0, StatusCode::GONE);
    assert!(r.members(&r.op).await.iter().all(|m| m["id"] != json!(lea)));
    let rt = r.w.rt.tenant(r.f.tenant).await.unwrap();
    let view = rt
        .graph
        .view(&rt.system_ctx(), &ko_store::Ref::main())
        .await
        .unwrap();
    let person = view.record::<Person>(lea.into()).await.unwrap().unwrap();
    assert!(person.value.email.is_none());
    let nodes = view
        .nodes_of_type(&ko_kernel::TypeName::new("Person"))
        .await
        .unwrap();
    assert!(
        nodes.iter().all(|n| !serde_json::to_string(&n.props)
            .unwrap()
            .contains("lea@example.com")),
        "the address is nowhere in the current graph"
    );
    // The address can be given to someone else again.
    r.invite("lea@example.com", false).await;
}

#[tokio::test]
async fn the_last_admin_cannot_be_erased() {
    let r = rig_with(WorldOptions {
        vault: true,
        ..WorldOptions::default()
    })
    .await;
    let boss = r.invite("boss@example.com", true).await;
    let res = r
        .call(&r.op, "POST", &format!("/v1/people/{boss}/erase"), None)
        .await;
    assert_eq!(res.status, StatusCode::CONFLICT, "{}", res.text());
    assert_eq!(res.code(), "last_admin");
    // Not erased: they still sign in.
    r.session_of(boss).await;
    // With a second admin it goes through.
    r.invite("second@example.com", true).await;
    let ok = r
        .call(&r.op, "POST", &format!("/v1/people/{boss}/erase"), None)
        .await;
    assert_eq!(ok.status, StatusCode::OK, "{}", ok.text());
    // A non-admin cannot even ask: the answer is the same 403 as before.
    let (_, member) = r.token_person("Mia", &["member"]).await;
    let no = r
        .call(&member, "POST", &format!("/v1/people/{boss}/erase"), None)
        .await;
    assert_eq!(no.status, StatusCode::FORBIDDEN);
}

// ------------------------------------------------------------------ first admin

#[tokio::test]
async fn the_first_admin_comes_from_the_environment_once() {
    let r = rig().await;
    // Only the operator exists (break-glass, no email): the workspace has no admin member.
    let out = bootstrap_admin(&r.state, "alpha", "First@Example.com")
        .await
        .unwrap();
    assert_eq!(out, Bootstrap::Added);
    let list = r.members(&r.op).await;
    let first = list
        .iter()
        .find(|m| m["email"] == "first@example.com")
        .unwrap();
    assert_eq!(first["admin"], true);
    assert_eq!(first["active"], true);
    assert_eq!(first["pending"], true);
    // They can sign in with a link.
    let id: PersonId = first["id"].as_str().unwrap().parse().unwrap();
    r.session_of(id).await;
    // A second start changes nothing, even with another address.
    assert_eq!(
        bootstrap_admin(&r.state, "alpha", "other@example.com")
            .await
            .unwrap(),
        Bootstrap::NotNeeded
    );
    assert_eq!(r.members(&r.op).await.len(), 1);
    // Unknown workspace and a bad address.
    assert_eq!(
        bootstrap_admin(&r.state, "nowhere", "x@example.com")
            .await
            .unwrap(),
        Bootstrap::NoWorkspace
    );
    assert!(
        bootstrap_admin(&r.state, "alpha", "not an email")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_member_who_exists_is_made_admin_not_added_twice() {
    let r = rig().await;
    let lea = r.invite("lea@example.com", false).await;
    r.patch(&r.op, lea, json!({ "active": false })).await;
    let out = bootstrap_admin(&r.state, "alpha", "LEA@example.com")
        .await
        .unwrap();
    assert_eq!(out, Bootstrap::Added);
    let list = r.members(&r.op).await;
    assert_eq!(list.len(), 1);
    assert_eq!(
        (list[0]["admin"].as_bool(), list[0]["active"].as_bool()),
        (Some(true), Some(true))
    );
}

/// A break-glass identity that is also a member row (the dev admin when it has an email): it is
/// listed, it is not counted as an admin, and it cannot be demoted or deactivated here.
#[tokio::test]
async fn a_break_glass_member_is_listed_but_not_counted_and_not_changeable() {
    let r = rig().await;
    let ops = r.invite("ops@example.com", true).await;
    r.tokens.insert_break_glass(
        "ops-token",
        Identity {
            tenant: r.f.tenant,
            person: ops,
        },
    );
    let boss = r.invite("boss@example.com", true).await;
    // Two admin rows, one counted: the real one is the last.
    let list = r.call(&r.op, "GET", "/v1/members", None).await.json();
    assert_eq!(list["members"].as_array().unwrap().len(), 2);
    assert_eq!(list["magic_link"], true);
    assert_eq!(list["scim_managed"], false);
    let res = r.patch(&r.op, boss, json!({ "admin": false })).await;
    assert_eq!(res.code(), "last_admin", "{}", res.text());
    // The operator's identity is protected.
    for body in [json!({ "admin": false }), json!({ "active": false })] {
        let res = r.patch(&r.op, ops, body).await;
        assert_eq!(res.status, StatusCode::CONFLICT, "{}", res.text());
        assert_eq!(res.code(), "break_glass_identity");
    }
    // Still an admin, still able to sign in with the token.
    let ops_cred = Cred::Bearer("ops-token".to_owned());
    assert_eq!(
        r.call(&ops_cred, "GET", "/v1/members", None).await.status,
        StatusCode::OK
    );
}

// ------------------------------------------------------------------ naming oneself

#[tokio::test]
async fn a_name_made_from_the_address_is_flagged_and_the_person_can_name_themselves() {
    let r = rig().await;
    // Added with no name: the start of the address becomes the name, and /v1/me says so.
    let lea = r.invite("lea.ng@example.com", false).await;
    let cookie = r.session_of(lea).await;
    let me = r.call(&cookie, "GET", "/v1/me", None).await.json();
    assert_eq!(me["display_name"], "lea.ng");
    assert_eq!(me["name_from_email"], true);

    // Bad names are refused and change nothing.
    for bad in [
        json!({ "display_name": "  " }),
        json!({ "display_name": "x".repeat(201) }),
        json!({}),
    ] {
        let res = r.call(&cookie, "PATCH", "/v1/me", Some(bad.clone())).await;
        assert!(res.status.is_client_error(), "{bad}: {}", res.status);
    }

    // Any member, not only an admin, names themselves; the flag goes.
    let res = r
        .call(
            &cookie,
            "PATCH",
            "/v1/me",
            Some(json!({ "display_name": "  Lea Ng " })),
        )
        .await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.text());
    assert_eq!(res.json()["display_name"], "Lea Ng");
    let me = r.call(&cookie, "GET", "/v1/me", None).await.json();
    assert_eq!(me["display_name"], "Lea Ng");
    assert_eq!(me["name_from_email"], false);
    // The admins' list shows it too, and the ledger records who, with no address.
    let row = r
        .members(&r.op)
        .await
        .into_iter()
        .find(|m| m["id"] == json!(lea))
        .unwrap();
    assert_eq!(row["name"], "Lea Ng");
    let ledger = r
        .call(&r.op, "GET", "/v1/audit?limit=1000", None)
        .await
        .text();
    assert!(ledger.contains("audit: member_named_self"));
    assert!(!ledger.contains("lea.ng@example.com"));

    // A person given a real name is not flagged.
    let named = r
        .call(
            &r.op,
            "POST",
            "/v1/members",
            Some(json!({ "email": "ben@example.com", "name": "Ben Okafor" })),
        )
        .await
        .json()["member"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let ben = r.session_of(named).await;
    assert_eq!(
        r.call(&ben, "GET", "/v1/me", None).await.json()["name_from_email"],
        false
    );
}

#[tokio::test]
async fn naming_oneself_needs_a_signed_in_person_and_is_refused_under_scim() {
    let r = rig().await;
    let none = r
        .call(
            &Cred::None,
            "PATCH",
            "/v1/me",
            Some(json!({ "display_name": "X" })),
        )
        .await;
    assert_eq!(none.status, StatusCode::UNAUTHORIZED);
    let lea = r.invite("lea@example.com", false).await;
    let cookie = r.session_of(lea).await;
    r.call(&r.op, "PUT", "/v1/settings/scim/token", None).await;
    let res = r
        .call(
            &cookie,
            "PATCH",
            "/v1/me",
            Some(json!({ "display_name": "Lea" })),
        )
        .await;
    assert_eq!(res.status, StatusCode::CONFLICT, "{}", res.text());
    assert!(res.text().contains("scim_managed"));
}
