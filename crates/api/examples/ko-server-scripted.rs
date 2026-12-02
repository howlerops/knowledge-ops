//! `ko-server-scripted`: a TEST-ONLY server for the browser suite of `apps/ui` (spec 0035).
//!
//! The in-memory runtime with a scripted model (the handler of `tests/common`, so the HTTP
//! tests and the browser tests share one model double), the built web UI served on the same
//! origin from `KO_UI_DIR`, and a small seeded tenant. No real model provider is ever called
//! and no data outlives the process. It binds to loopback only and says so on startup.
//!
//!     KO_UI_DIR=apps/ui/.nsh/out/KnowledgeOps \
//!         cargo run -p ko-api --example ko-server-scripted
//!
//! - `KO_BIND` (default `127.0.0.1:0`, a free port; must be a loopback address)
//! - `KO_UI_DIR` (required): the directory of the built UI
//!
//! Model settings (spec 0038): private model hosts are allowed (as with
//! `KO_ALLOW_PRIVATE_MODEL_HOSTS=1`), and a fake OpenAI-compatible provider listens on loopback.
//! Enter its address (printed as `fake provider: http://127.0.0.1:PORT`) under the Self-hosted
//! example to test and save a provider; once saved, answers come from it (same script).
//! A second, regulated tenant has its admin token `regco-admin-token`.
//!
//! On startup it prints `listening on http://127.0.0.1:PORT` to stdout once the tenant is
//! seeded. Tokens (fixed): `ada-token` (admin), `ann-token` (lead, cleared for confidential
//! knowledge), `ben-token` and `cara-token` (members).

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "../tests/common/mod.rs"]
mod common;

use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;

use axum::http::StatusCode;
use common::{FakeProvider, Fixture, World, claim, extraction};
use ko_api::{ApiState, Identity, router_with_ui, ui_dir_from_env};
use ko_control::HostPolicy;
use ko_kernel::PersonId;
use ko_models::{ChatRequest, Purpose};
use serde_json::{Value, json};

/// Said once to the ask hook below, and again by the browser tests.
const MEMORY: &str = "Runs renewals and prefers short answers.";
const SECRET: &str = "Acme gets SECRETDISCOUNT of forty percent.";
/// The company statement the browser test types, and the claim the worker extracts from it.
const ONBOARDING: &str = "Acme onboarding takes six weeks.";

fn router_reply(standalone: &str, intent: &str, noted: Option<&str>, terms: &[&str]) -> Value {
    json!({
        "ack": "Got it.", "plan": "answer", "clarifying_question": null,
        "search_terms": terms, "types": [],
        "standalone_question": standalone, "intent": intent, "noted": noted
    })
}

fn text_of(req: &ChatRequest) -> String {
    req.messages
        .iter()
        .map(|m| m.content.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

/// What a router, memory and extraction model would make of the messages the browser tests
/// send. Anything else falls through to the default model of `tests/common`.
fn script(req: &ChatRequest) -> Option<Result<Value, String>> {
    let text = text_of(req);
    match req.purpose {
        Purpose::Router => {
            let message = text
                .lines()
                .find_map(|l| l.strip_prefix("Question: "))
                .unwrap_or_default()
                .to_owned();
            let reply = match message.as_str() {
                // Nothing here matches by itself: retrieval relies on the carried focus.
                "what about their rebate?" => {
                    router_reply("What rebate does Acme have?", "question", None, &["zzzz"])
                }
                "I run renewals, keep answers short" => {
                    router_reply("", "preference", Some(&message), &[])
                }
                ONBOARDING => router_reply("", "statement", Some(ONBOARDING), &[]),
                _ => return None,
            };
            Some(Ok(reply))
        }
        Purpose::Memory => {
            let add = if text.contains("keep answers short") {
                json!([{ "kind": "preference", "text": MEMORY }])
            } else {
                json!([])
            };
            Some(Ok(json!({ "add": add, "update": [], "remove": [] })))
        }
        // The default answer says "Sources disagree" whenever a disagreement is listed in the
        // prompt, which the organisation summary does for every question of a tenant that has
        // one open conflict. Only an answer that uses two or more statements can disagree.
        Purpose::Answer => {
            let mut reply = common::answer(req);
            let uses = reply["used"].as_array().map_or(0, Vec::len);
            if uses < 2
                && let Some(t) = reply["answer"]
                    .as_str()
                    .and_then(|t| t.strip_prefix("Sources disagree: "))
            {
                reply["answer"] = json!(t);
            }
            Some(Ok(reply))
        }
        Purpose::Extraction if text.contains(ONBOARDING) => Some(Ok(extraction(vec![claim(
            "onboarding_duration",
            "six weeks",
            ONBOARDING,
        )]))),
        _ => None,
    }
}

/// Gives a person another role (tenant configuration; no endpoint does this yet).
async fn promote(w: &World, f: &Fixture, person: PersonId, role: &str) {
    use ko_kernel::{BranchName, Cause, HAS_ROLE, Role};
    use ko_store::Ref;
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let sys = rt.system_ctx();
    let view = rt.graph.view(&sys, &Ref::main()).await.unwrap();
    let role = view
        .records::<Role>()
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.value.name == role)
        .unwrap()
        .value
        .id;
    let mut tx = rt.graph.tx(&sys, &BranchName::main()).await.unwrap();
    tx.link(HAS_ROLE, person.into(), role.into());
    tx.commit_at(Cause::Human, "promote", Vec::new(), common::ts())
        .await
        .unwrap();
}

async fn thread(w: &World, token: &str, title: &str) -> String {
    let r = w
        .post("/v1/threads", token, json!({ "title": title }))
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    r.json()["id"].as_str().unwrap().to_owned()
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
    // The stream is read to its end, so the turn is stored when this returns.
    assert!(r.text().contains("event: turn"), "{}", r.text());
}

/// The tenant the browser tests run against: people with different roles, the Company
/// ontology, claims (one of them confidential), an open conflict and a shared thread with a
/// turn the viewer may not read.
async fn seed(w: &World) {
    let acme = w.tenant("acme").await;
    let (ann_id, ann) = w.member(&acme, "Ann", None, &["member"]).await;
    let (ben_id, _ben) = w.member(&acme, "Ben", None, &["member"]).await;
    let (cara_id, cara) = w.member(&acme, "Cara", None, &["member"]).await;
    for (alias, person) in [
        ("ada-token", acme.admin),
        ("ann-token", ann_id),
        ("ben-token", ben_id),
        ("cara-token", cara_id),
    ] {
        w.tokens.insert(
            alias,
            Identity {
                tenant: acme.tenant,
                person,
            },
        );
    }

    for (text, predicate, object) in [
        ("Acme renews every January.", "renewal", "January"),
        ("Acme rebate is three percent.", "rebate", "3 percent"),
    ] {
        w.tenant_claim(&acme, ann_id, text, claim(predicate, object, text))
            .await;
    }

    // An open conflict, about another customer so that Acme's answers stay undisturbed:
    // Cara flags Globex's payment terms as wrong.
    let statement = "Globex pays on net 30 terms.";
    w.tenant_extraction(
        &acme,
        ann_id,
        statement,
        json!({
            "entities": [{ "ref": "globex", "type": "Company", "name": "Globex", "props": {} }],
            "claims": [{
                "subject": "globex", "predicate": "payment_terms", "object_ref": null,
                "object_value": "net30", "statement": statement, "kind": "fact", "source": 1
            }],
            "questions": []
        }),
    )
    .await;
    let t = thread(w, &cara, "Globex payment terms").await;
    let r = w
        .post(
            &format!("/v1/threads/{t}/ask"),
            &cara,
            json!({ "message": "What are Globex's payment terms?" }),
        )
        .await;
    let events = common::parse_sse(&r.text());
    let turn = events.iter().find(|(e, _)| e == "turn").unwrap().1.clone();
    let answer = events
        .iter()
        .find(|(e, _)| e == "answer")
        .unwrap()
        .1
        .clone();
    let r = w
        .post(
            &format!("/v1/turns/{}/corrections", turn["id"].as_str().unwrap()),
            &cara,
            json!({
                "claim": answer["citations"][0]["claim"],
                "correction": "Globex pays on net 60 terms.", "confidential": false
            }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());

    // Ann's shared thread. She is made a lead, and tells a confidential discount, only after
    // the first two turns: a cleared asker's later answers are hidden from a viewer.
    let t = thread(w, &ann, "Acme renewal and discount").await;
    ask(w, &ann, &t, "When does Acme renew?").await;
    ask(w, &ann, &t, "what about their rebate?").await;
    promote(w, &acme, ann_id, "lead").await;
    w.script_ok(extraction(vec![claim("discount", "40 percent", SECRET)]));
    w.interview(&ann, "Acme discount", &[(SECRET, true)]).await;
    ask(w, &ann, &t, "What discount does Acme receive?").await;
    let r = w
        .send(
            axum::http::Method::PUT,
            &format!("/v1/threads/{t}/people/{ben_id}"),
            Some(&ann),
            Some(json!({ "role": "viewer" })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
}

#[tokio::main]
async fn main() -> ExitCode {
    eprintln!(
        "ko-server-scripted: FOR TESTS ONLY. Scripted model, in-memory data, fixed tokens, \
         loopback only. Not for production use."
    );
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(m) => {
            eprintln!("ko-server-scripted: {m}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), String> {
    let bind = std::env::var("KO_BIND").unwrap_or_else(|_| "127.0.0.1:0".to_owned());
    let addr: SocketAddr = bind
        .parse()
        .map_err(|_| format!("KO_BIND is not a socket address: {bind}"))?;
    if !addr.ip().is_loopback() {
        return Err(format!("KO_BIND must be a loopback address, not {bind}"));
    }
    let ui_dir = ui_dir_from_env().ok_or("KO_UI_DIR is not set: point it at the built UI")?;

    let w = World::with_host_policy(HostPolicy {
        allow_private: true,
    });
    *w.hook.lock().unwrap() = Some(Box::new(script));
    let provider = FakeProvider::start().await;
    provider.set_hook(script);
    seed(&w).await;
    let regco = w.regulated_tenant("regco").await;
    w.tokens.insert(
        "regco-admin-token",
        Identity {
            tenant: regco.tenant,
            person: regco.admin,
        },
    );
    let app = router_with_ui(
        ApiState {
            runtime: w.rt.clone(),
            auth: Arc::new(w.tokens.clone()),
            worker_inline: true,
        },
        &ui_dir,
    )
    .map_err(|e| e.to_string())?;
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| format!("cannot bind {bind}: {e}"))?;
    let bound = listener.local_addr().map_err(|e| e.to_string())?;
    println!(
        "tokens: ada-token (admin), ann-token (lead), ben-token (member), cara-token (member)"
    );
    println!("regulated tenant: regco-admin-token (admin)");
    println!("fake provider: {}", provider.base_url);
    println!("listening on http://{bound}");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .map_err(|e| e.to_string())
}
