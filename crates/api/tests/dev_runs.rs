#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Spec 0220: builds wait their turn and are counted against monthly caps, a build with no word
//! is lost, CI's results move a request (C10), engineers widen the lane, and the list and
//! `/v1/me` carry the budget and the role. Memory store; the Postgres store is in
//! `dev_store_pg.rs`.

mod common;
mod dev_kit;

use axum::http::StatusCode;
use chrono::{Duration, TimeZone, Utc};
use dev_kit::{Kit, Opts, failed, opened, outcome, sign, sign_upload, started};
use ko_api::{DISPATCH_FAILED, DevLane, DevLimits, DispatchAction, DispatchError};
use serde_json::{Value, json};

const ENG: &str = "acme:eng@example.com";
const OWNER: &str = "acme:owner@example.com";

fn limits(max_running: u32, per_person: u32, per_month: u32) -> DevLimits {
    DevLimits {
        max_running,
        runs_per_person: per_person,
        runs_per_month: per_month,
        ..DevLimits::default()
    }
}

#[tokio::test]
async fn at_most_max_running_build_and_the_next_starts_when_one_finishes() {
    let k = Kit::start(Opts::new(ENG).limits(limits(1, 10, 40)));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;

    let (a, r) = k.file_approved(&eng).await;
    assert_eq!(r.json()["status"], json!("dispatched"));
    assert_eq!(r.json()["dispatch"], json!("dispatched"));
    k.advance(Duration::minutes(1));
    let (b, r) = k.file_approved(&eng).await;
    assert_eq!(r.json()["status"], json!("queued"));
    assert_eq!(r.json()["dispatch"], json!("waiting"));
    assert_eq!(r.json()["request"]["waiting"], json!("slot"));
    k.advance(Duration::minutes(1));
    let (c, _) = k.file_approved(&eng).await;
    assert_eq!(k.rec.seen().len(), 1);

    // Started, then finished: the oldest approval starts next.
    assert_eq!(k.result(&a, &started(&a, 1)).await.status, StatusCode::OK);
    assert_eq!(k.status(&eng, &b).await, "queued");
    let r = k.result(&a, &opened(&a, 1, None)).await;
    assert_eq!(r.json()["status"], json!("opened"), "{}", r.text());
    assert_eq!(k.status(&eng, &b).await, "dispatched");
    assert_eq!(k.status(&eng, &c).await, "queued");
    let seen = k.rec.seen();
    assert_eq!(
        seen.iter()
            .map(|d| d.request_id.as_str())
            .collect::<Vec<_>>(),
        [a.as_str(), b.as_str()]
    );
    // A cancelled running build frees its slot too.
    k.post(&format!("/v1/dev/requests/{b}/cancel"), &eng, json!({}))
        .await;
    assert_eq!(k.status(&eng, &c).await, "dispatched");
    let list = k.get("/v1/dev/requests", &eng).await.json();
    assert_eq!(list["budget"]["running"], json!(1));
    assert_eq!(list["budget"]["max_running"], json!(1));
}

#[tokio::test]
async fn a_person_over_their_monthly_builds_gets_429_and_the_month_resets() {
    let k = Kit::start(Opts::new(ENG).limits(limits(5, 2, 40)));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    // 14 December: the month resets on 1 January, UTC.
    k.file_approved(&eng).await;
    k.file_approved(&eng).await;
    let id = k.file(&eng).await;
    let r = k.approve(&eng, &id).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.text());
    assert_eq!(r.json()["code"], json!("run_budget_spent"));
    assert_eq!(r.json()["details"]["scope"], json!("person"));
    let resets = Utc.with_ymd_and_hms(2027, 1, 1, 0, 0, 0).unwrap();
    assert_eq!(r.json()["details"]["resets_at"], json!(resets));
    // The text is kept: the request is still planned and can be approved later.
    assert_eq!(k.status(&eng, &id).await, "planned");
    // Filing still works.
    k.file(&eng).await;
    // A new month.
    k.advance(resets - k.now());
    let r = k.approve(&eng, &id).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let budget = k.get("/v1/dev/requests", &eng).await.json()["budget"].clone();
    assert_eq!(budget["runs_used"], json!(1));
    assert_eq!(budget["runs_limit"], json!(2));
    assert_eq!(
        budget["resets_at"],
        json!(Utc.with_ymd_and_hms(2027, 2, 1, 0, 0, 0).unwrap())
    );
}

#[tokio::test]
async fn zero_monthly_builds_blocks() {
    let k = Kit::start(Opts::new(ENG).limits(limits(1, 0, 40)));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let id = k.file(&eng).await;
    let r = k.approve(&eng, &id).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r.json()["code"], json!("run_budget_spent"));
    assert!(k.rec.seen().is_empty());
}

#[tokio::test]
async fn the_monthly_cap_for_everyone_holds() {
    let k = Kit::start(
        Opts::new("acme:eng@example.com,acme:eng2@example.com").limits(limits(5, 10, 3)),
    );
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let (_, eng2) = k.person(&f, "Eng2", "eng2@example.com").await;
    k.file_approved(&eng).await;
    k.file_approved(&eng).await;
    k.file_approved(&eng2).await;
    let id = k.file(&eng2).await;
    let r = k.approve(&eng2, &id).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r.json()["details"]["scope"], json!("everyone"));
    let budget = k.get("/v1/dev/requests", &eng2).await.json()["budget"].clone();
    assert_eq!(
        (budget["runs_used"].clone(), budget["everyone_used"].clone()),
        (json!(1), json!(3))
    );
    assert_eq!(budget["everyone_limit"], json!(3));
}

#[tokio::test]
async fn a_cancelled_waiting_request_gives_its_build_back() {
    let k = Kit::start(Opts::new(ENG).limits(limits(1, 2, 40)));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let (a, _) = k.file_approved(&eng).await;
    let (b, r) = k.file_approved(&eng).await;
    assert_eq!(r.json()["status"], json!("queued"));
    async fn used(k: &Kit, token: &str) -> Value {
        k.get("/v1/dev/requests", token).await.json()["budget"]["runs_used"].clone()
    }
    assert_eq!(used(&k, &eng).await, json!(2));
    let c = k
        .post(&format!("/v1/dev/requests/{b}/cancel"), &eng, json!({}))
        .await;
    assert_eq!(c.json()["status"], json!("cancelled"));
    assert_eq!(
        used(&k, &eng).await,
        json!(1),
        "the waiting build came back"
    );
    // A running build that is cancelled is not given back: it may already have run.
    k.post(&format!("/v1/dev/requests/{a}/cancel"), &eng, json!({}))
        .await;
    assert_eq!(used(&k, &eng).await, json!(1));
    // A planned request is cancelled too, with nothing to give back.
    let p = k.file(&eng).await;
    let c = k
        .post(&format!("/v1/dev/requests/{p}/cancel"), &eng, json!({}))
        .await;
    assert_eq!(c.json()["status"], json!("cancelled"));
    let c = k
        .post(&format!("/v1/dev/requests/{p}/cancel"), &eng, json!({}))
        .await;
    assert_eq!(c.status, StatusCode::CONFLICT);
    assert_eq!(c.json()["code"], json!("not_cancellable"));
}

#[tokio::test]
async fn a_failed_dispatch_gives_its_build_back_with_a_plain_reason() {
    let k = Kit::start(Opts::new(ENG).limits(limits(1, 1, 40)));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    k.rec.fail_with(Some(DispatchError::Refused(401)));
    let (a, r) = k.file_approved(&eng).await;
    assert_eq!(r.json()["status"], json!("failed"));
    assert_eq!(r.json()["dispatch"], json!("failed"));
    assert_eq!(r.json()["reason"], json!(DISPATCH_FAILED));
    assert!(!r.text().contains("401"), "{}", r.text());
    // The build came back, so the one allowed this month can still be used.
    k.rec.fail_with(None);
    let (_, r) = k.file_approved(&eng).await;
    assert_eq!(r.json()["status"], json!("dispatched"), "{}", r.text());
    // The person is told; the ledger has the HTTP status, as the system's entry.
    let n = k.get("/v1/dev/notifications", &eng).await.json();
    assert_eq!(n["items"][0]["kind"], json!("needs_you"));
    assert_eq!(n["items"][0]["request_id"], json!(a));
    let ledger = k.ledger(&f).await;
    let failed_entry = ledger
        .iter()
        .find(|(kind, _)| kind == "dev_request.failed")
        .unwrap();
    assert_eq!(failed_entry.1, json!("system"));
}

#[tokio::test]
async fn a_build_with_no_word_is_marked_lost_and_frees_its_slot() {
    let k = Kit::start(Opts::new(ENG).limits(DevLimits {
        stale_minutes: 30,
        ..limits(1, 10, 40)
    }));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let (a, _) = k.file_approved(&eng).await;
    let (b, _) = k.file_approved(&eng).await;
    k.advance(Duration::minutes(29));
    assert_eq!(k.status(&eng, &a).await, "dispatched");
    k.advance(Duration::minutes(2));
    // Looking at the list notices it.
    k.get("/v1/dev/requests", &eng).await;
    let v = k.request(&eng, &a).await;
    assert_eq!(v["status"], json!("failed"));
    assert_eq!(
        v["reason"],
        json!("We lost track of this build. Try asking again.")
    );
    // A late result for it changes nothing.
    let r = k.result(&a, &opened(&a, 1, None)).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.text());
    // The slot is free again: the waiting one starts on the next call that looks.
    k.approve(&eng, &k.file(&eng).await).await;
    assert_eq!(k.status(&eng, &b).await, "dispatched");
    let n = k.get("/v1/dev/notifications", &eng).await.json();
    assert!(
        n["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["request_id"] == json!(a) && i["kind"] == json!("needs_you"))
    );
}

#[tokio::test]
async fn the_callback_moves_the_request_at_every_outcome() {
    let k = Kit::start(Opts::new(ENG).limits(limits(5, 100, 100)));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;

    // started: still dispatched, with its run link and whether CI will run.
    let (a, _) = k.file_approved(&eng).await;
    let mut s = started(&a, 1);
    s["ci"] = json!("will_run");
    let r = k.result(&a, &s).await;
    assert_eq!(
        r.json(),
        json!({ "id": a, "status": "dispatched", "changed": true })
    );
    let v = k.request(&eng, &a).await;
    assert_eq!(
        v["run_url"],
        json!("https://github.com/acme/app/actions/runs/1001")
    );
    assert_eq!(v["ci"], json!("will_run"));
    // The same again changes nothing.
    assert_eq!(k.result(&a, &s).await.json()["changed"], json!(false));
    // opened.
    let r = k.result(&a, &opened(&a, 1, None)).await;
    assert_eq!(r.json()["status"], json!("opened"));
    let v = k.request(&eng, &a).await;
    assert_eq!(v["branch"], json!(format!("dev/{a}")));
    assert_eq!(
        v["pull_request_url"],
        json!("https://github.com/acme/app/pull/17")
    );

    // check_failed, refused, failed.
    let (b, _) = k.file_approved(&eng).await;
    let mut body = opened(&b, 1, None);
    body["check"] = json!("failed");
    assert_eq!(
        k.result(&b, &body).await.json()["status"],
        json!("check_failed")
    );
    let (c, _) = k.file_approved(&eng).await;
    let mut body = failed(&c, 1, "outside_lane");
    body["outcome"] = json!("refused");
    assert_eq!(k.result(&c, &body).await.json()["status"], json!("refused"));
    assert_eq!(
        k.request(&eng, &c).await["reason"],
        json!("The change went beyond the app's screens. An engineer can allow that.")
    );
    let (d, _) = k.file_approved(&eng).await;
    assert_eq!(
        k.result(&d, &failed(&d, 1, "push_failed")).await.json()["status"],
        json!("failed")
    );
    // A reason the server does not know is refused, as is a reason on an opened result.
    let (e, _) = k.file_approved(&eng).await;
    let r = k.result(&e, &failed(&e, 1, "rm -rf /")).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    let mut body = opened(&e, 1, None);
    body["reason"] = json!("agent_failed");
    assert_eq!(
        k.result(&e, &body).await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // merged and closed from the closed workflow.
    assert_eq!(
        k.result(&a, &outcome(&a, "merged", None)).await.json()["status"],
        json!("merged")
    );
    assert_eq!(
        k.result(&b, &outcome(&b, "closed", None)).await.json()["status"],
        json!("closed")
    );
    // A merged request cannot be closed afterwards.
    assert_eq!(
        k.result(&a, &outcome(&a, "closed", None)).await.status,
        StatusCode::CONFLICT
    );
    let kinds = k.ledger_kinds(&f).await;
    for want in [
        "dev_request.started",
        "dev_request.opened",
        "dev_request.check_failed",
        "dev_request.refused",
        "dev_request.failed",
        "dev_request.merged",
        "dev_request.closed",
    ] {
        assert!(kinds.iter().any(|k| k == want), "{want} in {kinds:?}");
    }
}

#[tokio::test]
async fn a_result_for_an_older_iteration_changes_nothing() {
    let k = Kit::start(Opts::new(ENG).limits(limits(5, 100, 100)));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let (a, _) = k.file_approved(&eng).await;
    k.result(&a, &opened(&a, 1, None)).await;
    let r = k
        .post(
            &format!("/v1/dev/requests/{a}/revise"),
            &eng,
            json!({ "message": "Make it blue" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["request"]["iteration"], json!(2));
    let before = k.request(&eng, &a).await;
    // The first try's late result: 200, stale, nothing written.
    let r = k.result(&a, &failed(&a, 1, "agent_failed")).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        r.json(),
        json!({ "id": a, "status": "dispatched", "changed": false, "stale": true })
    );
    assert_eq!(k.request(&eng, &a).await, before);
    // A try the server has not started yet is refused.
    let r = k.result(&a, &opened(&a, 3, None)).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    // The current try moves it.
    let r = k.result(&a, &opened(&a, 2, None)).await;
    assert_eq!(r.json()["status"], json!("opened"));
}

#[test]
fn the_signature_vectors_match_the_scripts() {
    // The same fixed vectors as scripts/dev/tests/test_dev.py (C10).
    let secret = "s".repeat(40);
    assert_eq!(
        sign(&secret, 1000, b"{}"),
        "t=1000,v1=df498cd3cfb8f137d6e03a7e90921a383f1ec6690804841eaf3400d551fb75e9"
    );
    assert_eq!(
        sign_upload(
            &secret,
            1000,
            "/v1/dev/requests/cr_AAAAAAAAAAAAAAAAAAAAAA/iterations/1/screenshots/after",
            b"\x89PNG\r\n\x1a\n",
        ),
        "t=1000,v1=2801ae5b0ed7b7d40529da16fcb66f5166f31d9a48a4a1cb932127a05f51c839"
    );
}

#[tokio::test]
async fn only_an_engineer_can_widen_the_lane_and_the_lane_reaches_the_dispatch() {
    let k = Kit::start(Opts::new(ENG).operators(OWNER).limits(limits(5, 10, 40)));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let (_, owner) = k.person(&f, "Owner", "owner@example.com").await;
    let (_, shaper) = k.person(&f, "Shaper", "shaper@example.com").await;
    k.grant(&owner, "acme", "shaper@example.com", "shaper", None)
        .await;

    let id = k.file(&shaper).await;
    assert_eq!(k.request(&shaper, &id).await["lane"], json!("ui"));
    // A shaper cannot see the control: the route is a 404 to them.
    let r = k
        .post(
            &format!("/v1/dev/requests/{id}/lane"),
            &shaper,
            json!({ "lane": "wide" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // An engineer can, on someone else's request, and the ledger notes it.
    let r = k
        .post(
            &format!("/v1/dev/requests/{id}/lane"),
            &eng,
            json!({ "lane": "wide" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["lane"], json!("wide"));
    let r = k
        .post(
            &format!("/v1/dev/requests/{id}/lane"),
            &eng,
            json!({ "lane": "everything" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        k.ledger_kinds(&f)
            .await
            .contains(&"dev_request.lane".to_owned())
    );
    // The shaper approves; the dispatch carries the lane.
    let r = k.approve(&shaper, &id).await;
    assert_eq!(r.json()["status"], json!("dispatched"), "{}", r.text());
    let d = k.rec.seen().pop().unwrap();
    assert_eq!(
        (d.lane, d.action, d.iteration),
        (DevLane::Wide, DispatchAction::Build, 1)
    );
    // Once running, the lane is fixed.
    let r = k
        .post(
            &format!("/v1/dev/requests/{id}/lane"),
            &eng,
            json!({ "lane": "ui" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn the_list_carries_the_budget_and_me_carries_the_role() {
    let k = Kit::start(Opts::new(ENG).operators(OWNER).limits(limits(2, 7, 30)));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let (_, owner) = k.person(&f, "Owner", "owner@example.com").await;
    let (_, shaper) = k.person(&f, "Shaper", "shaper@example.com").await;
    let (_, plain) = k.person(&f, "Plain", "plain@example.com").await;
    k.grant(&owner, "acme", "shaper@example.com", "shaper", Some(3))
        .await;

    let me = |t: String| {
        let k = &k;
        async move { k.get("/v1/me", &t).await.json() }
    };
    let m = me(eng.clone()).await;
    assert_eq!(
        (
            m["dev_role"].clone(),
            m["dev_operator"].clone(),
            m["dev_access"].clone()
        ),
        (json!("engineer"), json!(false), json!(true))
    );
    assert_eq!(m["dev_unread"], json!(0));
    let m = me(shaper.clone()).await;
    assert_eq!(
        (m["dev_role"].clone(), m["dev_access"].clone()),
        (json!("shaper"), json!(true))
    );
    let m = me(owner.clone()).await;
    assert_eq!(
        (
            m["dev_role"].clone(),
            m["dev_operator"].clone(),
            m["dev_access"].clone()
        ),
        (Value::Null, json!(true), json!(false))
    );
    let m = me(plain.clone()).await;
    assert_eq!(
        (m["dev_role"].clone(), m["dev_operator"].clone()),
        (Value::Null, json!(false))
    );

    k.file_approved(&shaper).await;
    let list = k.get("/v1/dev/requests", &shaper).await.json();
    let budget = &list["budget"];
    assert_eq!(
        budget,
        &json!({
            "runs_used": 1,
            "runs_limit": 3,
            "everyone_used": 1,
            "everyone_limit": 30,
            "running": 1,
            "max_running": 2,
            "resets_at": Utc.with_ymd_and_hms(2027, 1, 1, 0, 0, 0).unwrap(),
            "shapes_today": 0,
            "shapes_limit": 30,
        })
    );
    assert_eq!(
        k.get("/v1/dev/requests", &eng).await.json()["budget"]["runs_limit"],
        json!(7)
    );
    // Each request says whose it is, without an address.
    let row = &list["requests"][0];
    assert_eq!(row["mine"], json!(true));
    assert_eq!(
        row["requested_by"],
        json!({ "tenant_slug": "acme", "name": "Shaper" })
    );
    assert!(!list.to_string().contains("shaper@example.com"));
    // Everyone's requests: an engineer sees them, a shaper gets their own.
    let all = k.get("/v1/dev/requests?scope=all", &eng).await.json();
    assert_eq!(all["requests"].as_array().unwrap().len(), 1);
    assert_eq!(all["requests"][0]["mine"], json!(false));
    k.file(&eng).await;
    let theirs = k.get("/v1/dev/requests?scope=all", &shaper).await.json();
    assert_eq!(theirs["requests"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn reasons_are_plain_sentences() {
    let k = Kit::start(Opts::new(ENG).limits(limits(5, 100, 100)));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    // C3's table, word for word.
    for (code, text) in [
        (
            "invalid_request",
            "The build could not read the request. Try sending it again.",
        ),
        (
            "not_configured",
            "Building is not set up yet. An engineer needs to finish the setup.",
        ),
        (
            "agent_failed",
            "The assistant stopped before it finished. Try asking again, with more detail.",
        ),
        (
            "no_changes",
            "Nothing was changed. The request may need more detail.",
        ),
        (
            "patch_refused",
            "The change touched files it may not change, so it was not used.",
        ),
        (
            "outside_lane",
            "The change went beyond the app's screens. An engineer can allow that.",
        ),
        (
            "patch_does_not_apply",
            "The change no longer fits the latest app. Try asking again.",
        ),
        (
            "push_failed",
            "The change could not be saved to its branch. An engineer needs to look.",
        ),
        (
            "pull_request_failed",
            "The change was saved but could not be put up for review. An engineer needs to look.",
        ),
        (
            "branch_changed",
            "Someone changed this request's branch meanwhile. Try asking again.",
        ),
    ] {
        let (id, _) = k.file_approved(&eng).await;
        let r = k.result(&id, &failed(&id, 1, code)).await;
        assert_eq!(r.status, StatusCode::OK, "{code}: {}", r.text());
        assert_eq!(k.request(&eng, &id).await["reason"], json!(text), "{code}");
    }
    // ready_failed belongs to the hand-off only.
    let (id, _) = k.file_approved(&eng).await;
    let r = k.result(&id, &failed(&id, 1, "ready_failed")).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        DISPATCH_FAILED,
        "The build could not be started. An engineer needs to check the setup."
    );
    assert_eq!(
        ko_api::READY_FAILED,
        "It could not be handed to an engineer. Try again."
    );
    assert!(!ko_api::NOT_CONFIGURED_MESSAGE.contains('_'));
}
