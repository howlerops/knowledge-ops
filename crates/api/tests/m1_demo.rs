#![allow(clippy::unwrap_used)]
//! The M1 demo: the whole first-milestone scenario over HTTP only (after the tenant and its
//! people exist, which no endpoint creates). Every step asserts; assertions that depend on a
//! known gap in a lower crate are collected in `Gaps` so the later steps still run, and the
//! test fails at the end listing exactly which assertions failed and why.

mod common;

use axum::http::StatusCode;
use common::*;
use serde_json::{Value, json};

/// Assertions blocked by a gap in a lower crate. They are real assertions: if one fails the
/// test fails (after running the remaining steps).
#[derive(Default)]
struct Gaps(Vec<String>);

impl Gaps {
    fn check(&mut self, step: &str, ok: bool, what: &str) {
        if !ok {
            self.0.push(format!("step {step}: {what}"));
        }
    }
}

fn goals_reply() -> Value {
    json!({
        "types": [
            {
                "name": "Company", "description": "A customer or supplier",
                "props": [
                    { "name": "name", "kind": "text", "required": true, "description": "" },
                    { "name": "payment_terms", "kind": "text", "required": false, "description": "" }
                ],
                "serves_goals": [], "half_life_days": null
            },
            {
                "name": "Contract", "description": "An agreement with a company",
                "props": [{ "name": "title", "kind": "text", "required": true, "description": "" }],
                "serves_goals": [], "half_life_days": null
            }
        ],
        "relations": [{ "name": "signed_with", "from": "Contract", "to": "Company", "description": "" }],
        "rationale": "Customers and their contracts."
    })
}

fn statements(answer: &Value) -> Vec<String> {
    answer["citations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["statement"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn m1_demo() {
    let mut gaps = Gaps::default();
    let w = World::new();

    // 1. Provision tenant "acme" with an admin and two members, one managing the other.
    let acme = w.bare_tenant("acme").await;
    let admin = acme.admin_token.clone();
    let (ann_id, ann) = w.member(&acme, "Ann", None, &["member"]).await;
    let (_ben_id, ben) = w.member(&acme, "Ben", Some(ann_id), &["member"]).await;
    let r = w.get("/v1/me", &ann).await;
    assert_eq!(r.json()["display_name"], "Ann");
    assert_eq!(r.json()["roles"], json!(["member"]));

    // 2. The admin posts a goals transcript, reviews the proposal's diff and merges it.
    *w.ontology_reply.lock().unwrap() = Some(goals_reply());
    let r = w
        .post(
            "/v1/ontology/proposals",
            &admin,
            json!({ "transcript": "Goal: stop surprises with customer contracts.", "slug": "goals" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let branch = r.json()["branch"].as_str().unwrap().to_owned();
    assert_eq!(branch, "ontology/goals");
    let r = w.get(&format!("/v1/branches/{branch}/diff"), &admin).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let diff = r.json()["ontology_diff"].as_str().unwrap().to_owned();
    assert!(
        diff.contains("+ type Company") && diff.contains("+ type Contract"),
        "{diff}"
    );
    let r = w
        .post(&format!("/v1/branches/{branch}/merge"), &admin, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let r = w.get("/v1/ontology", &ann).await;
    let types: Vec<String> = r.json()["ontology"]["types"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(types, vec!["Company".to_owned(), "Contract".to_owned()]);

    // 3. Ann states a fact in a text interview; Ben states the opposite.
    w.script_ok(extraction(vec![claim(
        "payment_terms",
        "net30",
        "Acme pays net 30.",
    )]));
    w.interview(&ann, "Acme payment terms", &[("Acme pays net 30.", false)])
        .await;
    w.script_ok(extraction(vec![claim(
        "payment_terms",
        "net60",
        "Acme pays net 60.",
    )]));
    w.interview(&ben, "Acme payment terms", &[("Acme pays net 60.", false)])
        .await;

    // 4. One open conflict; the follow-up question is ranked first.
    let r = w.get("/v1/conflicts", &admin).await;
    let conflicts = r.json()["conflicts"].as_array().unwrap().clone();
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    assert_eq!(conflicts[0]["status"], "open");
    let sides: Vec<String> = conflicts[0]["claims"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["statement"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        sides.contains(&"Acme pays net 30.".to_owned())
            && sides.contains(&"Acme pays net 60.".to_owned())
    );
    let conflict_id = conflicts[0]["id"].as_str().unwrap().to_owned();
    let r = w.get("/v1/questions", &admin).await;
    let questions = r.json()["questions"].as_array().unwrap().clone();
    assert!(!questions.is_empty(), "no follow-up question was queued");
    let first = &questions[0];
    assert!(
        first["text"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("acme"),
        "{first}"
    );
    let top_score = first["score"].as_f64().unwrap();
    assert!(
        questions
            .iter()
            .all(|q| q["score"].as_f64().unwrap() <= top_score)
    );
    let follow_up = first["text"].as_str().unwrap().to_owned();

    // 5. Ben marks a reply confidential in a second interview. Ann (who manages Ben and can
    //    read his profile) cannot find the derived claim by search or by asking; the admin can.
    const SECRET: &str = "Acme gets a secret rebate of 12 percent.";
    w.script_ok(extraction(vec![claim("rebate", "12 percent", SECRET)]));
    w.interview(&ben, "Acme rebates", &[(SECRET, true)]).await;
    let r = w.get("/v1/search?q=rebate&limit=20", &ann).await;
    assert!(!r.text().contains("secret rebate"), "{}", r.text());
    assert!(
        r.json()["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|n| n["type"] != "Claim" && n["type"] != "Source")
    );
    let events = w.ask(&ann, "What rebate does Acme get?").await;
    assert!(
        !serde_json::to_string(&events)
            .unwrap()
            .contains("secret rebate")
    );
    let r = w.get("/v1/search?q=rebate&limit=20", &admin).await;
    assert!(
        r.json()["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["props"]["statement"] == SECRET),
        "admin cannot find the confidential claim: {}",
        r.text()
    );
    let events = w.ask(&admin, "What rebate does Acme get?").await;
    assert!(
        serde_json::to_string(&events)
            .unwrap()
            .contains("secret rebate")
    );

    // 6. Ask: ack first, tool steps, then an answer citing claims and the disagreement.
    let question = "What are Acme's payment terms?";
    let events = w.ask(&admin, question).await;
    let n = names(&events);
    assert_eq!(n[0], "ack");
    assert!(
        n.len() > 3 && n[1..n.len() - 1].iter().all(|e| *e == "tool"),
        "{n:?}"
    );
    assert_eq!(*n.last().unwrap(), "answer");
    let answer = events.last().unwrap().1.clone();
    let cited = statements(&answer);
    assert!(
        cited.contains(&"Acme pays net 30.".to_owned())
            && cited.contains(&"Acme pays net 60.".to_owned()),
        "{cited:?}"
    );
    assert!(
        answer["text"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("disagree"),
        "{answer}"
    );
    assert_eq!(answer["open_conflicts"].as_array().unwrap().len(), 1);
    let confidence_before = answer["confidence"].as_f64().unwrap();

    // 7. The admin resolves the conflict; asking again cites the winner, with more confidence.
    let winner = conflicts[0]["claims"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["statement"] == "Acme pays net 30.")
        .unwrap()["id"]
        .clone();
    let r = w
        .post(
            &format!("/v1/conflicts/{conflict_id}/resolve"),
            &admin,
            json!({ "winner": winner, "note": "The contract says net 30." }),
        )
        .await;
    // GAP G1: resolving a conflict whose claims sit in two people's PersonProfile scopes is
    // denied for everyone (ko-policy `PrivateScope` on any non-Read action; ko-conflict
    // `resolve` authorizes `ResolveConflict` on the conflict node). The assertions below are
    // the spec's and stay as written; they fail until that is fixed.
    gaps.check(
        "7",
        r.status == StatusCode::OK,
        &format!(
            "POST /v1/conflicts/{{id}}/resolve by the admin returned {} {} (expected 200)",
            r.status.as_u16(),
            r.text()
        ),
    );
    let r = w.get("/v1/conflicts", &admin).await;
    gaps.check(
        "7",
        r.json()["conflicts"].as_array().unwrap().is_empty(),
        "the conflict is still listed as open after the resolve request",
    );
    let events = w.ask(&admin, question).await;
    assert_eq!(*names(&events).last().unwrap(), "answer");
    let answer = events.last().unwrap().1.clone();
    gaps.check(
        "7",
        statements(&answer) == vec!["Acme pays net 30.".to_owned()],
        &format!(
            "asking again cites {:?}, expected only the winner",
            statements(&answer)
        ),
    );
    gaps.check(
        "7",
        answer["open_conflicts"].as_array().unwrap().is_empty(),
        "asking again still reports an open disagreement",
    );
    let after = answer["confidence"].as_f64().unwrap();
    gaps.check(
        "7",
        after > confidence_before,
        &format!("confidence after resolution {after} is not above {confidence_before}"),
    );

    // 8. A question nobody can answer comes back `unanswered` and joins the agenda.
    let unanswerable = "What is the airspeed velocity of a swallow?";
    let events = w.ask(&admin, unanswerable).await;
    assert_eq!(names(&events)[0], "ack");
    assert_eq!(*names(&events).last().unwrap(), "unanswered");
    let r = w.get("/v1/questions", &admin).await;
    let texts: Vec<String> = r.json()["questions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|q| q["text"].as_str().unwrap().to_owned())
        .collect();
    assert!(texts.iter().any(|t| t == unanswerable), "{texts:?}");
    assert!(
        texts.contains(&follow_up),
        "the conflict follow-up question left the agenda: {texts:?}"
    );

    // 9. The ledger shows the commits with their actors and causes.
    let r = w.get("/v1/ledger?limit=500", &admin).await;
    assert_eq!(r.status, StatusCode::OK);
    let commits = r.json()["commits"].as_array().unwrap().clone();
    let person = |id: &str| json!({ "person": id });
    let by = |msg: &str| {
        commits
            .iter()
            .filter(|c| c["message"] == msg)
            .cloned()
            .collect::<Vec<_>>()
    };
    let replies = by("interview reply");
    assert_eq!(replies.len(), 3);
    assert!(
        replies
            .iter()
            .any(|c| c["actor"] == person(&ann_id.to_string()))
    );
    assert!(
        replies
            .iter()
            .all(|c| c["cause"].get("interview").is_some())
    );
    // The merge fast-forwarded main to the proposal commit, which the admin made.
    let proposal = commits
        .iter()
        .find(|c| c["message"] == "ontology proposal goals")
        .unwrap_or_else(|| panic!("{commits:?}"));
    assert_eq!(proposal["actor"], person(&acme.admin.to_string()));
    assert_eq!(
        proposal["cause"],
        json!({ "system": { "job": "ontology-proposal" } })
    );
    assert!(
        commits
            .iter()
            .any(|c| c["actor"] == json!("system") && c["cause"].get("interview").is_some()),
        "no ingest commit"
    );
    gaps.check(
        "9",
        commits.iter().any(|c| {
            c["actor"] == person(&acme.admin.to_string())
                && c["message"]
                    .as_str()
                    .unwrap()
                    .to_lowercase()
                    .contains("resol")
        }),
        "no ledger commit by the admin resolving the conflict (follows from G1)",
    );
    assert!(
        commits
            .iter()
            .all(|c| c["at"].is_string() && c["id"].is_string())
    );

    // 10. A second tenant in the same process sees none of it.
    let globex = w.tenant("globex").await;
    let g = globex.admin_token.clone();
    let r = w.get("/v1/search?q=Acme&limit=50", &g).await;
    assert!(
        r.json()["nodes"].as_array().unwrap().is_empty(),
        "{}",
        r.text()
    );
    assert!(
        w.get("/v1/conflicts", &g).await.json()["conflicts"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        w.get("/v1/questions", &g).await.json()["questions"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let r = w.get("/v1/ontology", &g).await;
    let globex_types = r.json()["ontology"]["types"].as_array().unwrap().clone();
    assert_eq!(
        globex_types.len(),
        1,
        "globex has only its own Company type"
    );
    let r = w.get("/v1/ledger?limit=500", &g).await;
    let glob_commits = r.json()["commits"].as_array().unwrap().clone();
    assert!(glob_commits.iter().all(|c| c["message"] != "interview reply" && c["message"] != "ontology proposal goals"));
    assert!(glob_commits.len() < commits.len());
    let r = w
        .get(
            &format!(
                "/v1/nodes/{}",
                conflicts[0]["claims"][0]["id"].as_str().unwrap()
            ),
            &g,
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = w.get(&format!("/v1/nodes/{}", conflict_id), &g).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let events = w.ask(&g, question).await;
    assert_eq!(*names(&events).last().unwrap(), "unanswered");
    assert!(
        !serde_json::to_string(&events)
            .unwrap()
            .contains("Acme pays")
    );
    let r = w.get("/v1/branches", &g).await;
    assert!(
        r.json()["branches"]
            .as_array()
            .unwrap()
            .iter()
            .all(|b| !b["name"].as_str().unwrap().starts_with("ontology/goals"))
    );
    // And acme's people cannot reach globex's nodes with their own tokens.
    let r = w.get("/v1/search?q=Globex&limit=50", &admin).await;
    assert!(r.json()["nodes"].as_array().unwrap().is_empty());

    assert!(
        gaps.0.is_empty(),
        "M1 demo assertions blocked by gaps in lower crates:\n  {}",
        gaps.0.join("\n  ")
    );
}
