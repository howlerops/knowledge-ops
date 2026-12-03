#![allow(clippy::unwrap_used)]
mod common;

use axum::http::{Method, StatusCode, header};
use common::*;
use serde_json::{Value, json};

#[tokio::test]
async fn auth_required_and_tenant_from_token() {
    let w = World::new();
    let acme = w.tenant("acme").await;
    let globex = w.tenant("globex").await;

    // healthz needs no auth.
    let r = w.send(Method::GET, "/healthz", None, None).await;
    assert_eq!(r.status, StatusCode::OK);

    // Missing, unknown and malformed credentials are 401 with the error body.
    for token in [None, Some("nope"), Some("")] {
        let r = w.send(Method::GET, "/v1/me", token, None).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
        assert_eq!(r.json()["code"], "unauthorized");
        assert!(r.json()["error"].is_string());
        assert_eq!(r.headers[header::WWW_AUTHENTICATE], "Bearer");
    }
    let req = w
        .raw(
            Method::GET,
            "/v1/me",
            None,
            None,
            &[("authorization", "Basic abc")],
        )
        .await;
    assert_eq!(req.status(), StatusCode::UNAUTHORIZED);
    let r = w.send(Method::POST, "/mcp", None, Some(json!({}))).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    // The tenant is the token's tenant.
    let r = w.get("/v1/me", &acme.admin_token).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["tenant"]["slug"], "acme");
    assert_eq!(r.json()["person"], json!(acme.admin));
    assert!(
        r.json()["roles"]
            .as_array()
            .unwrap()
            .contains(&json!("admin"))
    );
    let r = w.get("/v1/me", &globex.admin_token).await;
    assert_eq!(r.json()["tenant"]["slug"], "globex");

    // No request field can pick a tenant: a body or query naming another is ignored.
    let r = w
        .post(
            "/v1/interviews?tenant=globex",
            &acme.admin_token,
            json!({ "topic": "x", "tenant": "globex", "tenant_id": globex.tenant }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED);
    let id = r.json()["id"].as_str().unwrap().to_owned();
    // The interview exists for acme's admin only.
    let r = w.get(&format!("/v1/nodes/{id}"), &acme.admin_token).await;
    assert_eq!(r.status, StatusCode::OK);
    let r = w.get(&format!("/v1/nodes/{id}"), &globex.admin_token).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    // A token for a person that is not in the tenant's graph is 403.
    w.tokens.insert(
        "ghost",
        ko_api::Identity {
            tenant: acme.tenant,
            person: ko_kernel::PersonId::new(),
        },
    );
    let r = w.get("/v1/me", "ghost").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.json()["code"], "unknown_person");
}

#[tokio::test]
async fn error_mapping() {
    let w = World::new();
    let f = w.tenant("acme").await;
    let (_, ann) = w.member(&f, "Ann", None, &["member"]).await;
    let (_, ben) = w.member(&f, "Ben", None, &["member"]).await;
    let admin = f.admin_token.as_str();

    // 400: bad JSON, missing fields, empty values, malformed ids, bad query.
    let req = w
        .raw(Method::POST, "/v1/interviews", Some(admin), None, &[])
        .await;
    assert_eq!(req.status(), StatusCode::BAD_REQUEST); // empty body is `{}`: topic missing
    let r = w
        .post("/v1/interviews", admin, json!({ "topic": "  " }))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(r.json()["code"], "bad_request");
    let r = w.get("/v1/nodes/not-a-uuid", admin).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w.get("/v1/search", admin).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w.get("/v1/search?q=x&limit=abc", admin).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w.post("/v1/ask", admin, json!({ "question": "" })).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w
        .post(
            "/v1/ontology/proposals",
            admin,
            json!({ "transcript": "t", "slug": "Bad Slug" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w
        .post(
            "/v1/interviews",
            admin,
            json!({ "topic": "x".repeat(2 * 1024 * 1024) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(r.json()["code"], "payload_too_large");

    // 403: authorization denials.
    for uri in ["/v1/ledger", "/v1/branches"] {
        let r = w.get(uri, &ann).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{uri}");
        assert_eq!(r.json()["code"], "forbidden");
    }
    let r = w
        .post(
            "/v1/ontology/proposals",
            &ann,
            json!({ "transcript": "t", "slug": "x" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    // 404: unknown ids, and a node the caller may not read is the same response.
    let r = w
        .post(
            &format!("/v1/interviews/{}/start", uuid::Uuid::new_v4()),
            &ann,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = w
        .post("/v1/interviews", &ann, json!({ "topic": "private" }))
        .await;
    let iv = r.json()["id"].as_str().unwrap().to_owned();
    let hidden = w.get(&format!("/v1/nodes/{iv}"), &ben).await;
    let missing = w
        .get(&format!("/v1/nodes/{}", uuid::Uuid::new_v4()), &ben)
        .await;
    assert_eq!(hidden.status, StatusCode::NOT_FOUND);
    assert_eq!(hidden.status, missing.status);
    assert_eq!(hidden.json(), missing.json());
    // Someone else's interview is also a 404 for actions, not a 403.
    let r = w
        .post(&format!("/v1/interviews/{iv}/start"), &ben, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = w.get("/v1/branches/nope/diff", admin).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = w
        .post(
            &format!("/v1/conflicts/{}/resolve", uuid::Uuid::new_v4()),
            admin,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = w.get("/v1/nothing-here", admin).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    // 409: wrong interview status.
    let r = w
        .post(&format!("/v1/interviews/{iv}/start"), &ann, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = w
        .post(&format!("/v1/interviews/{iv}/start"), &ann, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.json()["code"], "wrong_status");

    // Every error body has exactly an error and a code (plus optional details), nothing else.
    for r in [hidden, missing] {
        let mut keys: Vec<String> = r.json().as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(keys, vec!["code".to_owned(), "error".to_owned()]);
    }
}

#[tokio::test]
async fn interview_flow_over_http() {
    let w = World::new();
    let f = w.tenant("acme").await;
    let (_, ann) = w.member(&f, "Ann", None, &["member"]).await;

    let r = w
        .post(
            "/v1/interviews",
            &ann,
            json!({ "topic": "Acme payments", "mode": "text", "language": "en" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED);
    assert_eq!(r.json()["status"], "scheduled");
    let id = r.json()["id"].as_str().unwrap().to_owned();

    // Replying before starting is a state error.
    let r = w
        .post(
            &format!("/v1/interviews/{id}/reply?wait=25"),
            &ann,
            json!({ "text": "hi" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);

    let r = w
        .post(
            &format!("/v1/interviews/{id}/start"),
            &ann,
            json!({ "consent": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["interviewer"], "Tell me more.");
    assert_eq!(r.json()["done"], false);

    let r = w
        .post(
            &format!("/v1/interviews/{id}/reply?wait=25"),
            &ann,
            json!({ "text": "Acme pays net 30.", "language": "en" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["interviewer"], "Tell me more.");
    let r = w
        .post(
            &format!("/v1/interviews/{id}/reply?wait=25"),
            &ann,
            json!({ "text": "   " }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // Completing queues ingest, which the inline worker runs before the response returns.
    w.script_ok(extraction(vec![claim(
        "payment_terms",
        "net30",
        "Acme pays net 30.",
    )]));
    let r = w
        .post(
            &format!("/v1/interviews/{id}/complete?wait=25"),
            &ann,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["status"], "completed");
    assert_eq!(r.json()["replies"], 1);
    let r = w.get("/v1/search?q=net%2030&limit=5", &ann).await;
    assert_eq!(r.status, StatusCode::OK);
    let nodes = r.json()["nodes"].as_array().unwrap().clone();
    assert!(
        nodes
            .iter()
            .any(|n| n["type"] == "Claim" && n["props"]["statement"] == "Acme pays net 30."),
        "{nodes:?}"
    );

    // Completed interviews cannot be completed or replied to again.
    let r = w
        .post(
            &format!("/v1/interviews/{id}/complete?wait=25"),
            &ann,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);

    // Declining a scheduled interview.
    let r = w
        .post("/v1/interviews", &ann, json!({ "topic": "other" }))
        .await;
    let other = r.json()["id"].as_str().unwrap().to_owned();
    let r = w
        .post(&format!("/v1/interviews/{other}/decline"), &ann, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["result"], "declined");
    let r = w
        .post(&format!("/v1/interviews/{other}/start"), &ann, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn ask_streams_ack_first_then_tools_then_answer() {
    let w = World::new();
    let f = w.tenant("acme").await;
    let (_, ann) = w.member(&f, "Ann", None, &["member"]).await;
    w.script_ok(extraction(vec![claim(
        "payment_terms",
        "net30",
        "Acme pays net 30.",
    )]));
    w.interview(&ann, "Acme payments", &[("Acme pays net 30.", false)])
        .await;

    let events = w.ask(&ann, "What are Acme's payment terms?").await;
    let n = names(&events);
    assert_eq!(n[0], "ack");
    assert_eq!(events[0].1["text"], "Looking into it.");
    assert_eq!(*n.last().unwrap(), "answer");
    assert!(n[1..n.len() - 1].iter().all(|e| *e == "tool"), "{n:?}");
    assert!(n.len() >= 4);
    let tools: Vec<&str> = events[1..n.len() - 1]
        .iter()
        .map(|(_, d)| d["tool"].as_str().unwrap())
        .collect();
    assert_eq!(tools.first(), Some(&"search"));
    assert_eq!(tools.last(), Some(&"compose"));
    let answer = &events.last().unwrap().1;
    assert!(answer["text"].as_str().unwrap().contains("[1]"));
    assert_eq!(answer["citations"][0]["statement"], "Acme pays net 30.");

    // A question nobody can answer is a terminal `unanswered`.
    let events = w
        .ask(&ann, "What is the airspeed velocity of a swallow?")
        .await;
    assert_eq!(*names(&events).last().unwrap(), "unanswered");
    assert_eq!(names(&events)[0], "ack");

    // A model failure mid-way ends the stream with a safe `error` event.
    *w.answer_fails.lock().unwrap() = true;
    let events = w.ask(&ann, "What are Acme's payment terms?").await;
    let (last, data) = events.last().unwrap();
    assert_eq!(last, "error");
    assert_eq!(data["code"], "model_unavailable");
    assert!(!data.to_string().contains("secret provider detail"));
    assert_eq!(names(&events)[0], "ack");
}

/// The ack reaches the client while the answer call is still blocked inside the model.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ask_ack_is_sent_before_the_rest_of_the_work() {
    use http_body_util::BodyExt;
    let w = World::new();
    let f = w.tenant("acme").await;
    let (_, ann) = w.member(&f, "Ann", None, &["member"]).await;
    w.script_ok(extraction(vec![claim(
        "payment_terms",
        "net30",
        "Acme pays net 30.",
    )]));
    w.interview(&ann, "Acme payments", &[("Acme pays net 30.", false)])
        .await;

    let (release, gate) = std::sync::mpsc::channel();
    *w.answer_gate.lock().unwrap() = Some(gate);
    let response = w
        .raw(
            Method::POST,
            "/v1/ask",
            Some(&ann),
            Some(json!({ "question": "What are Acme's payment terms?" })),
            &[],
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body();
    let frame = body.frame().await.unwrap().unwrap();
    let first = String::from_utf8(frame.into_data().unwrap().to_vec()).unwrap();
    let events = parse_sse(&first);
    assert_eq!(names(&events), vec!["ack"], "first frame: {first}");
    // Only now let the model finish.
    release.send(()).unwrap();
    let mut rest = String::new();
    while let Some(frame) = body.frame().await {
        if let Ok(data) = frame.unwrap().into_data() {
            rest.push_str(core::str::from_utf8(&data).unwrap());
        }
    }
    let events = parse_sse(&rest);
    assert_eq!(*names(&events).last().unwrap(), "answer", "{rest}");
}

#[tokio::test]
async fn conflicts_list_and_resolve() {
    let w = World::new();
    let f = w.tenant("acme").await;
    // Tenant-scoped sources, ingested directly.
    let (ann_id, ann) = w.member(&f, "Ann", None, &["member"]).await;
    w.tenant_claim(
        &f,
        ann_id,
        "Acme pays net 30.",
        claim("payment_terms", "net30", "Acme pays net 30."),
    )
    .await;
    w.tenant_claim(
        &f,
        ann_id,
        "Acme pays net 60.",
        claim("payment_terms", "net60", "Acme pays net 60."),
    )
    .await;
    let admin = f.admin_token.as_str();

    let r = w.get("/v1/conflicts", admin).await;
    assert_eq!(r.status, StatusCode::OK);
    let conflicts = r.json()["conflicts"].as_array().unwrap().clone();
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    let c = &conflicts[0];
    assert_eq!(c["status"], "open");
    let claims = c["claims"].as_array().unwrap();
    assert_eq!(claims.len(), 2);
    let id = c["id"].as_str().unwrap().to_owned();
    let net30 = claims
        .iter()
        .find(|x| x["statement"] == "Acme pays net 30.")
        .unwrap()["id"]
        .clone();

    // A member who does not own the conflict cannot resolve it.
    let r = w
        .post(
            &format!("/v1/conflicts/{id}/resolve"),
            &ann,
            json!({ "winner": net30 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());

    // A winner that is not one of the claims is a validation error.
    let r = w
        .post(
            &format!("/v1/conflicts/{id}/resolve"),
            admin,
            json!({ "winner": uuid::Uuid::new_v4() }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    let before = w.ask(admin, "What are the payment terms for Acme?").await;
    let before = before.last().unwrap().1.clone();
    assert_eq!(before["citations"].as_array().unwrap().len(), 2, "{before}");
    assert_eq!(before["open_conflicts"].as_array().unwrap().len(), 1);

    let r = w
        .post(
            &format!("/v1/conflicts/{id}/resolve"),
            admin,
            json!({ "winner": net30, "note": "contract says 30" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["status"], "resolved");

    // Asking again cites only the winner, with more confidence and no open disagreement.
    let after = w.ask(admin, "What are the payment terms for Acme?").await;
    let after = after.last().unwrap().1.clone();
    assert_eq!(after["citations"].as_array().unwrap().len(), 1, "{after}");
    assert_eq!(after["citations"][0]["statement"], "Acme pays net 30.");
    assert!(after["open_conflicts"].as_array().unwrap().is_empty());
    assert!(
        after["confidence"].as_f64().unwrap() > before["confidence"].as_f64().unwrap(),
        "{before} {after}"
    );
    let r = w.get("/v1/conflicts", admin).await;
    assert!(r.json()["conflicts"].as_array().unwrap().is_empty());
    let r = w
        .post(
            &format!("/v1/conflicts/{id}/resolve"),
            admin,
            json!({ "winner": net30 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.json()["code"], "already_resolved");
}

fn proposal_reply() -> Value {
    json!({
        "types": [{
            "name": "Company", "description": "A customer or supplier",
            "props": [{ "name": "name", "kind": "text", "required": true, "description": "" }],
            "serves_goals": [], "half_life_days": null
        }],
        "relations": [], "rationale": "Goals mention customers."
    })
}

#[tokio::test]
async fn ontology_proposal_and_merge_admin_only() {
    let w = World::new();
    let f = w.bare_tenant("acme").await;
    let (_, ann) = w.member(&f, "Ann", None, &["member"]).await;
    let (_, lea) = w.member(&f, "Lea", None, &["lead"]).await;
    let admin = f.admin_token.as_str();
    *w.ontology_reply.lock().unwrap() = Some(proposal_reply());

    let body = json!({ "transcript": "We want to track customers.", "slug": "first" });
    assert_eq!(
        w.post("/v1/ontology/proposals", &ann, body.clone())
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.post("/v1/ontology/proposals", &lea, body.clone())
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    let r = w.post("/v1/ontology/proposals", admin, body).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    assert_eq!(r.json()["branch"], "ontology/first");
    assert!(
        r.json()["diff"]
            .as_str()
            .unwrap()
            .contains("+ type Company")
    );

    // Not on main yet.
    let r = w.get("/v1/ontology", admin).await;
    assert!(r.json()["ontology"]["types"].as_array().unwrap().is_empty());

    // Branch listing, diff and merge need the merge permission.
    assert_eq!(
        w.get("/v1/branches/ontology/first/diff", &ann).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.post("/v1/branches/ontology/first/merge", &ann, json!({}))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    let r = w.get("/v1/branches", admin).await;
    let names: Vec<String> = r.json()["branches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        names.contains(&"main".to_owned()) && names.contains(&"ontology/first".to_owned()),
        "{names:?}"
    );
    let r = w.get("/v1/branches/ontology/first/diff", admin).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert!(
        r.json()["ontology_diff"]
            .as_str()
            .unwrap()
            .contains("+ type Company")
    );
    assert!(!r.json()["entries"].as_array().unwrap().is_empty());

    // The same branch name percent-encoded works too.
    let r = w.get("/v1/branches/ontology%2Ffirst/diff", admin).await;
    assert_eq!(r.status, StatusCode::OK);

    // Even a lead who may merge cannot merge ontology changes made by... anyone: the merge
    // itself is allowed for leads (Action::Merge), but main is only changed by the merge.
    let r = w.post("/v1/branches/main/merge", admin, json!({})).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w
        .post("/v1/branches/ontology/first/merge", admin, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let outcome = r.json()["outcome"].as_str().unwrap().to_owned();
    assert!(
        outcome == "merged" || outcome == "fast_forward",
        "{outcome}"
    );
    let r = w.get("/v1/ontology", &ann).await;
    assert_eq!(r.json()["ontology"]["types"][0]["name"], "Company");
}

#[tokio::test]
async fn ledger_lists_commits_with_actor_and_cause() {
    let w = World::new();
    let f = w.tenant("acme").await;
    let (ann_id, ann) = w.member(&f, "Ann", None, &["member"]).await;
    w.script_ok(extraction(vec![claim(
        "payment_terms",
        "net30",
        "Acme pays net 30.",
    )]));
    let iv = w
        .interview(&ann, "Acme payments", &[("Acme pays net 30.", false)])
        .await;

    assert_eq!(
        w.get("/v1/ledger", &ann).await.status,
        StatusCode::FORBIDDEN
    );
    let r = w.get("/v1/ledger?limit=100", &f.admin_token).await;
    assert_eq!(r.status, StatusCode::OK);
    let commits = r.json()["commits"].as_array().unwrap().clone();
    assert!(commits.len() >= 5, "{commits:?}");
    for c in &commits {
        assert!(c["id"].is_string() && c["message"].is_string() && c["at"].is_string());
        assert!(c.get("actor").is_some() && c.get("cause").is_some());
    }
    // Ann's reply is by Ann, caused by the interview; ingest is by the system, same cause.
    let reply = commits
        .iter()
        .find(|c| c["message"] == "interview reply")
        .unwrap();
    assert_eq!(reply["actor"], json!({ "person": ann_id }));
    assert_eq!(reply["cause"], json!({ "interview": iv }));
    let extracted = commits
        .iter()
        .find(|c| c["actor"] == json!("system") && c["cause"] == json!({ "interview": iv }))
        .unwrap_or_else(|| panic!("{commits:?}"));
    assert!(extracted["message"].is_string());
    let added = commits
        .iter()
        .find(|c| c["message"].as_str().unwrap().starts_with("add person"))
        .unwrap();
    assert_eq!(added["actor"], json!({ "person": f.admin }));
    assert_eq!(added["cause"], json!("human"));

    // The limit applies; newest first.
    let r = w.get("/v1/ledger?limit=2", &f.admin_token).await;
    let two = r.json()["commits"].as_array().unwrap().clone();
    assert_eq!(two.len(), 2);
    assert_eq!(two[0]["id"], commits[0]["id"]);
}
