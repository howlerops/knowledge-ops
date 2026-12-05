#![allow(clippy::unwrap_used)]
//! The M3 demo: conversations that carry context, remember, and teach the graph, over HTTP
//! only (after the tenant and its people exist, which no endpoint creates). Every step
//! asserts and the test fails fast.

mod common;

use axum::http::{Method, StatusCode};
use common::*;
use ko_models::{ChatRequest, Purpose};
use serde_json::{Value, json};

const MEMORY: &str = "Runs renewals and prefers short answers.";
const SECRET: &str = "Acme gets SECRETDISCOUNT of forty percent.";
const NEW_FACT: &str = "Acme pays on net 45 terms.";

fn router(standalone: &str, intent: &str, noted: Option<&str>, terms: &[&str]) -> Value {
    json!({
        "ack": "Got it.", "plan": "answer", "clarifying_question": null,
        "search_terms": terms, "types": [],
        "standalone_question": standalone, "intent": intent, "noted": noted
    })
}

/// What a router would make of each message of the script.
fn script_router(req: &ChatRequest) -> Option<Result<Value, String>> {
    match req.purpose {
        Purpose::Router => {
            let text: String = req.messages.iter().map(|m| m.content.clone()).collect();
            let message = text
                .lines()
                .find_map(|l| l.strip_prefix("Question: "))
                .unwrap_or_default()
                .to_owned();
            let reply = match message.as_str() {
                "When does Acme renew?" => router(&message, "question", None, &["renews", "Acme"]),
                // Nothing here matches by itself: retrieval relies on the carried focus.
                "what about their rebate?" => {
                    router("What rebate does Acme have?", "question", None, &["zzzz"])
                }
                "I run renewals, keep answers short" => {
                    router("", "preference", Some(&message), &[])
                }
                m if m == NEW_FACT => router("", "statement", Some(m), &[]),
                "What are Acme's payment terms?" => {
                    router(&message, "question", None, &["pays", "terms"])
                }
                "What discount does Acme receive?" => {
                    router(&message, "question", None, &["SECRETDISCOUNT"])
                }
                "What is Acme's parking policy?" => {
                    router(&message, "question", None, &["parking"])
                }
                "What is Acme's mascot?" => router(&message, "question", None, &["mascot"]),
                other => panic!("unscripted message: {other}"),
            };
            Some(Ok(reply))
        }
        Purpose::Memory => {
            let text: String = req.messages.iter().map(|m| m.content.clone()).collect();
            let add = if text.contains("keep answers short") {
                json!([{ "kind": "preference", "text": MEMORY }])
            } else {
                json!([])
            };
            Some(Ok(json!({ "add": add, "update": [], "remove": [] })))
        }
        _ => None,
    }
}

fn sent(req: &ChatRequest) -> String {
    serde_json::to_string(req).unwrap()
}

/// Requests made after the first `mark`, for a purpose.
fn since(w: &World, mark: usize, purpose: Purpose) -> Vec<ChatRequest> {
    w.chat
        .requests()
        .into_iter()
        .skip(mark)
        .filter(|r| r.purpose == purpose)
        .collect()
}

fn mark(w: &World) -> usize {
    w.chat.requests().len()
}

async fn new_thread(w: &World, token: &str) -> String {
    let r = w.post("/v1/threads", token, json!({})).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    r.json()["id"].as_str().unwrap().to_owned()
}

/// POST /v1/threads/{id}/ask and parse the stream.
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

fn event<'a>(events: &'a [(String, Value)], name: &str) -> &'a Value {
    &events
        .iter()
        .find(|(e, _)| e == name)
        .unwrap_or_else(|| panic!("no `{name}` event in {:?}", names(events)))
        .1
}

fn cited(answer: &Value) -> Vec<String> {
    answer["citations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["statement"].as_str().unwrap().to_owned())
        .collect()
}

/// Gives a person another role (tenant configuration; no endpoint does this yet).
async fn promote(w: &World, f: &Fixture, person: ko_kernel::PersonId, role: &str) {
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
    tx.commit_at(Cause::Human, "promote", Vec::new(), ts())
        .await
        .unwrap();
}

#[tokio::test]
async fn m3_demo() {
    let w = World::new();
    *w.hook.lock().unwrap() = Some(Box::new(script_router));

    // 1. Tenant "acme": an admin, Ann (a lead, cleared for confidential knowledge) and Ben
    //    (a member). The company knows when Acme renews and its rebate. Ann is promoted to
    //    lead, and tells a confidential discount, only before step 8: a cleared asker's
    //    answers that use packs are labelled by the pack's clearance profile, so they would
    //    all be hidden from Ben (see the report of spec 0033).
    let acme = w.tenant("acme").await;
    let admin = acme.admin_token.clone();
    let (ann_id, ann) = w.member(&acme, "Ann", None, &["member"]).await;
    let (ben_id, ben) = w.member(&acme, "Ben", None, &["member"]).await;
    let r = w.get("/v1/me", &ann).await;
    assert_eq!(r.json()["can"], json!([]), "{}", r.text());
    let r = w.get("/v1/me", &admin).await;
    assert!(
        r.json()["can"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c == "admin"),
        "{}",
        r.text()
    );
    assert_eq!(w.get("/v1/me", &ben).await.json()["can"], json!([]));
    w.tenant_claim(
        &acme,
        ann_id,
        "Acme renews every January.",
        claim("renewal", "January", "Acme renews every January."),
    )
    .await;
    w.tenant_claim(
        &acme,
        ann_id,
        "Acme rebate is three percent.",
        claim("rebate", "3 percent", "Acme rebate is three percent."),
    )
    .await;

    // 2. Ann asks about a customer, then "what about their rebate?": the second answer is
    //    about that customer. The router saw the first turn, and the thread reloads.
    let thread = new_thread(&w, &ann).await;
    let events = ask(&w, &ann, &thread, "When does Acme renew?").await;
    assert_eq!(
        cited(event(&events, "answer")),
        vec!["Acme renews every January."]
    );
    assert!(
        names(&events).ends_with(&["turn"]),
        "the stored turn follows the answer: {:?}",
        names(&events)
    );
    let m = mark(&w);
    let events = ask(&w, &ann, &thread, "what about their rebate?").await;
    let router_seen = since(&w, m, Purpose::Router);
    assert_eq!(router_seen.len(), 1);
    let router_text = sent(&router_seen[0]);
    assert!(
        router_text.contains("When does Acme renew?")
            && router_text.contains("what about their rebate?"),
        "the router did not see the first turn"
    );
    assert_eq!(
        cited(event(&events, "answer")),
        vec!["Acme rebate is three percent."]
    );
    // A fresh thread carries no history: the same follow-up reaches the router alone.
    // (The answer itself is not a control here: the tenant pack also holds the rebate.)
    let other = new_thread(&w, &ann).await;
    let m = mark(&w);
    ask(&w, &ann, &other, "what about their rebate?").await;
    let fresh = since(&w, m, Purpose::Router);
    assert_eq!(fresh.len(), 1);
    assert!(
        !sent(&fresh[0]).contains("When does Acme renew?"),
        "a new thread's router request carries another thread's history"
    );
    let r = w.get(&format!("/v1/threads/{thread}"), &ann).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let detail = r.json();
    assert_eq!(detail["title"], "When does Acme renew?");
    assert_eq!(detail["role"], "owner");
    let turns = detail["turns"].as_array().unwrap();
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[1]["message"], "what about their rebate?");
    assert_eq!(
        turns[1]["standalone_question"],
        "What rebate does Acme have?"
    );
    let last_step = turns[1]["steps"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert_eq!(last_step["event"], "answer");

    // 3. "I run renewals, keep answers short": noted, not answered; the worker makes a
    //    memory, which shows in /v1/memory; the next question's model requests carry it.
    assert_eq!(
        w.get("/v1/memory", &ann).await.json()["memories"],
        json!([])
    );
    let events = ask(&w, &ann, &thread, "I run renewals, keep answers short").await;
    assert!(names(&events).contains(&"noted"), "{:?}", names(&events));
    assert!(!names(&events).contains(&"answer"));
    // Preferences are not company knowledge: nothing is offered.
    assert!(!names(&events).contains(&"capture"));
    let r = w.get("/v1/memory", &ann).await;
    let memories = r.json()["memories"].as_array().unwrap().clone();
    assert_eq!(memories.len(), 1, "{}", r.text());
    assert_eq!(memories[0]["text"], MEMORY);
    assert_eq!(memories[0]["kind"], "preference");
    let memory_id = memories[0]["id"].as_str().unwrap().to_owned();
    let r = w.get("/v1/memory/settings", &ann).await;
    assert_eq!(r.json()["enabled"], true);

    // 4. She states a new fact: a capture offer, and nothing in the graph until she saves.
    let m = mark(&w);
    let events = ask(&w, &ann, &thread, NEW_FACT).await;
    assert!(names(&events).contains(&"noted"), "{:?}", names(&events));
    assert!(
        since(&w, m, Purpose::Router)
            .iter()
            .all(|r| sent(r).contains(MEMORY)),
        "her next question's model request does not carry the memory"
    );
    let capture = event(&events, "capture").clone();
    assert_eq!(capture["status"], "offered");
    assert_eq!(capture["text"], NEW_FACT);
    let capture_id = capture["id"].as_str().unwrap().to_owned();
    // Nobody else can find it anywhere; Ann finds only her own private turn and offer, never
    // a company Claim or Source.
    for token in [&admin, &ben] {
        let r = w.get("/v1/search?q=net+45&limit=50", token).await;
        assert!(!r.text().contains("net 45"), "{}", r.text());
    }
    let r = w.get("/v1/search?q=net+45&limit=50", &ann).await;
    let found: Vec<String> = r.json()["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n.to_string().contains("net 45"))
        .map(|n| n["type"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        found.iter().all(|t| t == "Turn" || t == "CaptureProposal"),
        "the fact reached company knowledge before it was saved: {found:?}"
    );
    let events = ask(
        &w,
        &ben,
        &new_thread(&w, &ben).await,
        "What are Acme's payment terms?",
    )
    .await;
    assert!(
        names(&events).contains(&"unanswered"),
        "{:?}",
        names(&events)
    );
    // Only Ann may decide her offer.
    let r = w
        .post(&format!("/v1/captures/{capture_id}/save"), &ben, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text());
    // A reload shows the offer still waiting.
    let r = w.get(&format!("/v1/threads/{thread}"), &ann).await;
    let offered = r.json()["turns"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["capture"]["status"] == "offered")
        .count();
    assert_eq!(offered, 1);

    // 5. She saves it; the worker ingests it. Ben's question is answered from it, citing
    //    Ann as the source.
    w.script_ok(extraction(vec![claim("payment_terms", "net45", NEW_FACT)]));
    let r = w
        .post(
            &format!("/v1/captures/{capture_id}/save"),
            &ann,
            json!({ "confidential": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let r = w
        .post(&format!("/v1/captures/{capture_id}/save"), &ann, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "saving twice: {}", r.text());
    assert_eq!(r.json()["code"], "already_decided");
    let ben_thread = new_thread(&w, &ben).await;
    let events = ask(&w, &ben, &ben_thread, "What are Acme's payment terms?").await;
    let answer = event(&events, "answer").clone();
    assert_eq!(cited(&answer), vec![NEW_FACT], "{answer}");
    let source = answer["citations"][0]["sources"][0]
        .as_str()
        .unwrap()
        .to_owned();
    let r = w.get(&format!("/v1/nodes/{source}"), &ben).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(
        r.json()["node"]["props"]["author"],
        json!(ann_id),
        "the cited source is not attributed to Ann: {}",
        r.text()
    );

    // 6. Ben flags the cited claim as wrong: a conflict opens, with a follow-up question.
    assert!(
        w.get("/v1/conflicts", &admin).await.json()["conflicts"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let turn_id = event(&events, "turn")["id"].as_str().unwrap().to_owned();
    let claim_id = answer["citations"][0]["claim"].as_str().unwrap().to_owned();
    // Someone who cannot read the turn cannot correct through it.
    let r = w
        .post(
            &format!("/v1/turns/{turn_id}/corrections"),
            &admin,
            json!({ "claim": claim_id, "correction": "Acme pays on net 10 terms." }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text());
    let r = w
        .post(
            &format!("/v1/turns/{turn_id}/corrections"),
            &ben,
            json!({
                "claim": claim_id, "correction": "Acme pays on net 60 terms.",
                "confidential": false
            }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let r = w.get("/v1/conflicts", &admin).await;
    let conflicts = r.json()["conflicts"].as_array().unwrap().clone();
    assert_eq!(conflicts.len(), 1, "{}", r.text());
    let sides: Vec<String> = conflicts[0]["claims"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["statement"].as_str().unwrap().to_owned())
        .collect();
    assert!(sides.contains(&NEW_FACT.to_owned()), "{sides:?}");
    assert!(
        sides.contains(&"Acme pays on net 60 terms.".to_owned()),
        "{sides:?}"
    );
    let r = w.get("/v1/questions", &admin).await;
    let questions = r.json()["questions"].as_array().unwrap().clone();
    assert!(
        questions[0]["text"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("acme")
            && questions[0]["score"].as_f64().unwrap() >= 1.0,
        "no conflict follow-up question leads the agenda: {}",
        r.text()
    );
    // Rating: helpful, replaced by not helpful.
    for (rating, comment) in [("helpful", None), ("not_helpful", Some("still wrong"))] {
        let body = match comment {
            Some(c) => json!({ "rating": rating, "comment": c }),
            None => json!({ "rating": rating }),
        };
        let r = w
            .send(
                Method::PUT,
                &format!("/v1/turns/{turn_id}/rating"),
                Some(&ben),
                Some(body),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    }
    let r = w.get(&format!("/v1/threads/{ben_thread}"), &ben).await;
    assert_eq!(
        r.json()["turns"][0]["rating"],
        "not_helpful",
        "{}",
        r.text()
    );

    // 7. A gap asked three times outranks a newer gap in /v1/questions.
    let gaps = new_thread(&w, &ann).await;
    for _ in 0..3 {
        let events = ask(&w, &ann, &gaps, "What is Acme's parking policy?").await;
        assert!(names(&events).contains(&"unanswered"));
    }
    let events = ask(&w, &ann, &gaps, "What is Acme's mascot?").await;
    assert!(names(&events).contains(&"unanswered"));
    let r = w.get("/v1/questions", &ann).await;
    let questions = r.json()["questions"].as_array().unwrap().clone();
    let find = |text: &str| {
        questions
            .iter()
            .position(|q| q["text"] == text)
            .unwrap_or_else(|| panic!("`{text}` is not on the agenda: {}", r.text()))
    };
    let (often, newer) = (
        find("What is Acme's parking policy?"),
        find("What is Acme's mascot?"),
    );
    assert!(
        often < newer,
        "the repeated gap does not outrank the newer one: {}",
        r.text()
    );
    assert_eq!(questions[often]["asks"], 3);
    assert_eq!(questions[newer]["asks"], 1);
    assert_eq!(questions[often]["priority"], questions[newer]["priority"]);
    assert!(
        questions[often]["score"].as_f64().unwrap() > questions[newer]["score"].as_f64().unwrap()
    );

    // 8. Ann asks about the confidential discount in the thread, then shares the thread
    //    with Ben as a viewer. Ben reads the turns he is cleared for, sees a placeholder
    //    for the confidential one, cannot ask, and cannot see Ann's memories anywhere.
    promote(&w, &acme, ann_id, "lead").await;
    let r = w.get("/v1/me", &ann).await;
    assert_eq!(
        r.json()["can"],
        json!(["merge", "resolve_conflict", "manage_skill"]),
        "{}",
        r.text()
    );
    w.script_ok(extraction(vec![claim("discount", "40 percent", SECRET)]));
    w.interview(&ann, "Acme discount", &[(SECRET, true)]).await;
    let events = ask(&w, &ann, &thread, "What discount does Acme receive?").await;
    assert_eq!(cited(event(&events, "answer")), vec![SECRET]);
    let r = w.get("/v1/people?q=be", &ann).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let people = r.json()["people"].as_array().unwrap().clone();
    assert_eq!(people.len(), 1, "{}", r.text());
    assert_eq!(people[0]["display_name"], "Ben");
    assert_eq!(people[0]["id"], json!(ben_id));
    assert!(
        people[0].as_object().unwrap().len() == 2,
        "id and name only"
    );
    assert_eq!(
        w.get(&format!("/v1/threads/{thread}"), &ben).await.status,
        StatusCode::NOT_FOUND,
        "not shared yet"
    );
    let r = w
        .send(
            Method::PUT,
            &format!("/v1/threads/{thread}/people/{ben_id}"),
            Some(&ann),
            Some(json!({ "role": "viewer" })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    // Only the owner shares.
    let r = w
        .send(
            Method::PUT,
            &format!("/v1/threads/{thread}/people/{ben_id}"),
            Some(&ben),
            Some(json!({ "role": "participant" })),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
    assert_eq!(r.json()["code"], "not_owner");

    let r = w.get(&format!("/v1/threads/{thread}"), &ben).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert!(!r.text().contains("SECRETDISCOUNT"), "{}", r.text());
    let detail = r.json();
    assert_eq!(detail["role"], "viewer");
    assert_eq!(detail["shared"], true);
    let turns = detail["turns"].as_array().unwrap().clone();
    assert_eq!(turns.len(), 5, "{}", r.text());
    for (i, turn) in turns.iter().enumerate() {
        if i == 4 {
            assert_eq!(turn["hidden"], true, "{turn}");
            assert_eq!(turn["index"], 4);
            assert_eq!(turn["asker"], json!(ann_id));
            assert!(turn.get("message").is_none() && turn.get("steps").is_none());
        } else {
            assert!(
                turn.get("hidden").is_none(),
                "turn {i} should be visible: {turn}"
            );
            assert!(turn["message"].is_string());
        }
    }
    assert_eq!(turns[0]["message"], "When does Acme renew?");
    // Ben sees the thread in his list, marked shared; he cannot ask, rename or delete.
    let r = w.get("/v1/threads", &ben).await;
    let listed = r.json()["threads"].as_array().unwrap().clone();
    let shared = listed.iter().find(|t| t["id"] == thread.as_str()).unwrap();
    assert_eq!(
        (shared["role"].as_str(), shared["shared"].as_bool()),
        (Some("viewer"), Some(true))
    );
    let r = w
        .post(
            &format!("/v1/threads/{thread}/ask"),
            &ben,
            json!({ "message": "What is Acme's mascot?" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
    assert_eq!(r.json()["code"], "read_only");
    let r = w
        .send(
            Method::PATCH,
            &format!("/v1/threads/{thread}"),
            Some(&ben),
            Some(json!({ "title": "mine" })),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
    let r = w
        .send(
            Method::DELETE,
            &format!("/v1/threads/{thread}"),
            Some(&ben),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());

    // Ben cannot see Ann's memories: not in his list, not by id, not in any request his
    // questions caused, and not for the admin either.
    assert_eq!(
        w.get("/v1/memory", &ben).await.json()["memories"],
        json!([])
    );
    for token in [&ben, &admin] {
        let r = w.get(&format!("/v1/nodes/{memory_id}"), token).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text());
        let r = w.get("/v1/search?q=short+answers&limit=50", token).await;
        assert!(!r.text().contains(MEMORY), "{}", r.text());
        let r = w
            .send(
                Method::PATCH,
                &format!("/v1/memory/{memory_id}"),
                Some(token),
                Some(json!({ "text": "mine now" })),
            )
            .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text());
        let r = w
            .send(
                Method::DELETE,
                &format!("/v1/memory/{memory_id}"),
                Some(token),
                None,
            )
            .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text());
    }
    let m = mark(&w);
    let events = ask(&w, &ben, &ben_thread, "What are Acme's payment terms?").await;
    assert!(names(&events).contains(&"answer"));
    assert!(
        w.chat
            .requests()
            .iter()
            .skip(m)
            .all(|r| !sent(r).contains(MEMORY)),
        "Ann's memory reached a model request made for Ben"
    );

    // An admin who is not in the thread gets 404 for it, never 403.
    for (method, uri, body) in [
        (Method::GET, format!("/v1/threads/{thread}"), None),
        (
            Method::POST,
            format!("/v1/threads/{thread}/ask"),
            Some(json!({ "message": "hi" })),
        ),
        (
            Method::PATCH,
            format!("/v1/threads/{thread}"),
            Some(json!({ "title": "x" })),
        ),
        (Method::DELETE, format!("/v1/threads/{thread}"), None),
        (
            Method::PUT,
            format!("/v1/threads/{thread}/people/{ben_id}"),
            Some(json!({ "role": "viewer" })),
        ),
    ] {
        let r = w.send(method.clone(), &uri, Some(&admin), body).await;
        assert_eq!(
            r.status,
            StatusCode::NOT_FOUND,
            "{method} {uri}: {}",
            r.text()
        );
    }
    let r = w.get("/v1/threads", &admin).await;
    assert_eq!(r.json()["threads"], json!([]));

    // 9. Ann deletes a memory; her next request no longer carries it.
    let m = mark(&w);
    let events = ask(&w, &ann, &thread, "What discount does Acme receive?").await;
    assert!(names(&events).contains(&"answer"));
    assert!(
        since(&w, m, Purpose::Answer)
            .iter()
            .all(|r| sent(r).contains(MEMORY)),
        "before deleting, her answers carry the memory"
    );
    let r = w
        .send(
            Method::DELETE,
            &format!("/v1/memory/{memory_id}"),
            Some(&ann),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text());
    assert_eq!(
        w.get("/v1/memory", &ann).await.json()["memories"],
        json!([])
    );
    let m = mark(&w);
    let events = ask(&w, &ann, &thread, "What discount does Acme receive?").await;
    assert!(names(&events).contains(&"answer"));
    let after = w.chat.requests();
    assert!(after.len() > m);
    assert!(
        after.iter().skip(m).all(|r| !sent(r).contains(MEMORY)),
        "the deleted memory still reaches a model request"
    );
}
