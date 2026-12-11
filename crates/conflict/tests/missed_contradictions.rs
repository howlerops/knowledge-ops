//! Spec 0188: the contradictions a full seed left undetected, as one fixture.
//!
//! Each case is two statements that disagree about one fact and are recorded under different
//! subjects (two documents), as the Acme seed plants them. Around each pair the fixture puts what
//! a real tenant has: restatements of the new claim's own value in other documents (they rank
//! above the other side by words), many claims on the new claim's own subject, and an open
//! conflict that a third value must join. The judge is a scripted model that decides like a
//! careful reader (same topic and a different number: contradicts); the tests are about what is
//! put before it and what happens to its verdicts, not about its judgement.
//!
//! `real_model_seed_pairs` (ignored) runs the same fixture against the real model.

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use common::*;
use ko_conflict::{ConflictEngine, DetectConfig};
use ko_kernel::*;
use ko_models::{ChatModel, ChatRequest, MockChat};
use serde_json::json;

/// What the judge reads a statement's topic from.
const TOPICS: &[(&str, &str)] = &[
    ("customer data", "retention"),
    ("outage", "outage"),
    ("on-call", "oncall"),
    ("hotel", "hotel"),
    ("approve", "approval"),
    ("recovery point", "rpo"),
    ("finance team", "teamsize"),
    ("renews", "renewal"),
];

fn topic(statement: &str) -> Option<&'static str> {
    let s = statement.to_lowercase();
    TOPICS.iter().find(|(k, _)| s.contains(k)).map(|(_, t)| *t)
}

/// The numbers in a statement, number words one to ten read as digits.
fn numbers(statement: &str) -> Vec<String> {
    let words = [
        "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
    ];
    let mut s = statement.to_lowercase();
    for (i, w) in words.iter().enumerate() {
        s = s.replace(w, &(i + 1).to_string());
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in s.chars().chain(std::iter::once(' ')) {
        if c.is_ascii_digit() {
            cur.push(c);
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Answers a main check like a careful reader and a confirm check like one too: same topic is
/// one matter; a different number for it is a contradiction, the same number support.
fn reader() -> MockChat {
    MockChat::new().with_handler(|req: &ChatRequest| {
        let content = &req.messages[0].content;
        let system = req.system.clone().unwrap_or_default();
        if system.contains("about one matter") {
            let lines: Vec<&str> = content.lines().collect();
            let a = lines.get(1).copied().unwrap_or_default();
            let b = lines.get(4).copied().unwrap_or_default();
            let same = topic(a).is_some() && topic(a) == topic(b);
            return Ok(reply(
                json!({ "same_matter": same, "explanation": "judged" }),
            ));
        }
        let new = content.lines().nth(1).unwrap_or_default().to_owned();
        let results: Vec<_> = candidates_of(req)
            .into_iter()
            .map(|(i, t)| {
                let rel = if topic(&new).is_some() && topic(&new) == topic(&t) {
                    if numbers(&new) == numbers(&t) {
                        "supports"
                    } else {
                        "contradicts"
                    }
                } else {
                    "unrelated"
                };
                json!({"index": i, "relation": rel, "explanation": "judged"})
            })
            .collect();
        Ok(reply(json!({ "results": results })))
    })
}

struct Case {
    id: &'static str,
    subject_a: &'static str,
    a: &'static str,
    subject_b: &'static str,
    b: &'static str,
    /// Found in the second group, when a conflict about the same matter is already open.
    later: bool,
}

const CASES: &[Case] = &[
    Case {
        id: "C04",
        subject_a: "Security and data retention policy",
        a: "Customer data is deleted 60 days after the contract ends, and backups roll off within 35 days after that.",
        subject_b: "Sales playbook",
        b: "On termination we delete customer data within 30 days, and confirm in writing.",
        later: false,
    },
    Case {
        id: "C05",
        subject_a: "Security and data retention policy",
        a: "Customer data is deleted 60 days after the contract ends, and backups roll off within 35 days after that.",
        subject_b: "Onboarding guide",
        b: "When a contract ends, we keep the customer data for 90 days so they can export it, and then delete it.",
        later: true,
    },
    Case {
        id: "C09",
        subject_a: "Postmortem 2026-05-14 database failover",
        a: "The May outage of the Acme Close web application and API lasted 38 minutes.",
        subject_b: "Q3 2026 business review",
        b: "The 52-minute outage in May is the reason Northfield's renewal is difficult.",
        later: true,
    },
    Case {
        id: "C11",
        subject_a: "Incident process",
        a: "The on-call engineer takes a two-week rotation, with a secondary for the second week.",
        subject_b: "On-call rota rules",
        b: "On-call shifts are one week, Monday 10:00 UTC to the next Monday 10:00 UTC.",
        later: false,
    },
    Case {
        id: "C12",
        subject_a: "Expense and travel policy",
        a: "Hotels are reimbursed up to $220 a night, taxes included, in most cities.",
        subject_b: "Expense policy update",
        b: "The hotel limit is $250 a night in all major cities.",
        later: false,
    },
    Case {
        id: "C13",
        subject_a: "Expense and travel policy",
        a: "A manager approves an expense of up to $500 after the fact, without Finance.",
        subject_b: "Expense policy update",
        b: "New managers can approve expenses of up to $1,000 without Finance.",
        later: false,
    },
    Case {
        id: "C16",
        subject_a: "Architecture",
        a: "The recovery point objective is 15 minutes and the recovery time objective is 4 hours.",
        subject_b: "Security and data retention policy",
        b: "The recovery point objective is 1 hour and the recovery time objective is 8 hours.",
        later: false,
    },
    Case {
        id: "C19",
        subject_a: "Ideal customer profile",
        a: "Acme sells to a finance team of at least 6 people.",
        subject_b: "Sales playbook",
        b: "A qualified opportunity is a finance team of 8 or more people.",
        later: false,
    },
];

/// The seed's third value of C09: a save that quotes support tickets, in conflict with the
/// postmortem before the review is read.
const C09_SAVE: (&str, &str) = (
    "Support ticket notes",
    "Support ticket data puts the May outage at 47 minutes.",
);

struct Fixture {
    w: World,
    /// `(case id, other side, new side)`
    cases: Vec<(&'static str, ClaimId, ClaimId)>,
    first_group: Vec<ClaimId>,
    second_group: Vec<ClaimId>,
}

async fn link(w: &World, a: NodeId, b: NodeId) {
    let mut tx = w.graph.tx(&w.admin_ctx(), &main()).await.unwrap();
    tx.link("RELATED_TO", a, b);
    tx.commit_at(Cause::Human, "link", vec![], ts())
        .await
        .unwrap();
}

/// What surrounds the new claim of a busy tenant: restatements of it in other documents (they
/// rank above the other side by words), claims on its own subject, claims on subjects linked to
/// it, and statements that name its subject. Each of the four sources has more than the twelve
/// places a check has.
async fn surround(w: &World, subject: NodeId, subject_name: &str, statement: &str, tag: &str) {
    for (k, how) in [
        "in a summary",
        "in a faq",
        "on a battle card",
        "in a handbook",
        "in a deck",
    ]
    .iter()
    .enumerate()
    {
        let s = w.subject(&format!("{tag} summary {k}"), None).await;
        w.assert(claim(
            s,
            &format!("restates{k}"),
            "x",
            &format!("{statement} (restated {how})"),
        ))
        .await;
    }
    for k in 0..14 {
        w.assert(claim(
            subject,
            &format!("filler{k}"),
            "x",
            &format!("{tag} note {k} about an unrelated procedure"),
        ))
        .await;
    }
    for k in 0..3 {
        let l = w.subject(&format!("{tag} neighbour {k}"), None).await;
        link(w, subject, l).await;
        for j in 0..4 {
            w.assert(claim(
                l,
                &format!("linked{j}"),
                "x",
                &format!("{tag} neighbour {k} keeps record {j} for audits"),
            ))
            .await;
        }
    }
    for k in 0..8 {
        let m = w.subject(&format!("{tag} mention {k}"), None).await;
        w.assert(claim(
            m,
            "mention",
            "x",
            &format!("The {subject_name} is reviewed by owner {k} every quarter"),
        ))
        .await;
    }
}

async fn fixture(w: World) -> Fixture {
    let mut subjects: BTreeMap<&str, NodeId> = BTreeMap::new();
    for c in CASES {
        for name in [c.subject_a, c.subject_b] {
            if !subjects.contains_key(name) {
                subjects.insert(name, w.subject(name, None).await);
            }
        }
    }
    let save_subject = w.subject(C09_SAVE.0, None).await;
    let mut cases = Vec::new();
    let mut first_group = Vec::new();
    let mut second_group = Vec::new();
    let mut existing: BTreeMap<&str, ClaimId> = BTreeMap::new();
    for c in CASES {
        let e = match existing.get(c.a) {
            Some(e) => *e,
            None => {
                let e = w
                    .assert(claim(
                        subjects[c.subject_a],
                        &format!("{}-a", c.id),
                        "a",
                        c.a,
                    ))
                    .await;
                existing.insert(c.a, e);
                e
            }
        };
        surround(&w, subjects[c.subject_b], c.subject_b, c.b, c.id).await;
        let n = w
            .assert(claim(
                subjects[c.subject_b],
                &format!("{}-b", c.id),
                "b",
                c.b,
            ))
            .await;
        cases.push((c.id, e, n));
        if c.later {
            second_group.push(n);
        } else {
            first_group.push(n);
        }
        if c.id == "C09" {
            // the earlier save of the third value, checked in the first group
            let s = w
                .assert(claim(save_subject, "C08-b", "b", C09_SAVE.1))
                .await;
            first_group.push(s);
            cases.push(("C08", e, s));
        }
    }
    Fixture {
        w,
        cases,
        first_group,
        second_group,
    }
}

async fn run(f: &Fixture, engine: &ConflictEngine) -> Vec<(&'static str, bool)> {
    let w = &f.w;
    engine
        .detect(&w.sys(), &main(), &f.first_group, ts())
        .await
        .unwrap();
    engine
        .detect(&w.sys(), &main(), &f.second_group, ts())
        .await
        .unwrap();
    let conflicts = w.conflicts().await;
    f.cases
        .iter()
        .map(|(id, e, n)| {
            let found = conflicts
                .iter()
                .any(|c| c.value.claims.contains(e) && c.value.claims.contains(n));
            (*id, found)
        })
        .collect()
}

fn table(found: &[(&'static str, bool)]) -> String {
    found
        .iter()
        .map(|(id, f)| format!("{id}={}", if *f { "found" } else { "MISSED" }))
        .collect::<Vec<_>>()
        .join(" ")
}

#[tokio::test]
async fn every_contradiction_between_documents_is_found() {
    let f = fixture(world_with(reader(), DetectConfig::default()).await).await;
    let found = run(&f, &f.w.engine).await;
    println!("seed contradictions: {}", table(&found));
    assert!(found.iter().all(|(_, f)| *f), "{}", table(&found));
    // C05 and C09 joined the conflict that was already open for the matter: one conflict per matter
    let conflicts = f.w.conflicts().await;
    let of = |id: &str| {
        let (_, e, n) = f.cases.iter().find(|(i, _, _)| *i == id).unwrap();
        conflicts
            .iter()
            .find(|c| c.value.claims.contains(e) && c.value.claims.contains(n))
            .unwrap()
            .value
            .id
    };
    assert_eq!(
        of("C04"),
        of("C05"),
        "the 90-day value joins the open conflict"
    );
    assert_eq!(
        of("C08"),
        of("C09"),
        "the 52-minute value joins the open conflict"
    );
    assert_eq!(
        conflicts.len(),
        7,
        "one conflict per matter: {}",
        conflicts.len()
    );
}

/// A judge that says two customers' renewal dates contradict (the mistake of spec 0054) does
/// not make a conflict, and the second check (which here says they are not one matter) is what
/// stops it, not the absence of a call.
#[tokio::test]
async fn a_wrong_cross_subject_verdict_is_still_dropped() {
    let model = MockChat::new().with_handler(|req: &ChatRequest| {
        let system = req.system.clone().unwrap_or_default();
        if system.contains("about one matter") {
            return Ok(reply(json!({ "same_matter": false, "explanation": "two customers" })));
        }
        let results: Vec<_> = candidates_of(req)
            .into_iter()
            .map(|(i, _)| json!({"index": i, "relation": "contradicts", "explanation": "dates differ"}))
            .collect();
        Ok(reply(json!({ "results": results })))
    });
    let w = world_with(model, DetectConfig::default()).await;
    let a = w.subject("Customer A", None).await;
    let b = w.subject("Customer B", None).await;
    w.assert(claim(
        a,
        "renewal",
        "march",
        "Account one renews every March",
    ))
    .await;
    let n = w
        .assert(claim(b, "renewal", "june", "Account two renews every June"))
        .await;
    let d = w
        .engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap();
    assert!(d.conflicts.is_empty());
    assert!(w.conflicts().await.is_empty());
    let asked = w.model.requests();
    assert_eq!(asked.len(), 2, "the check, then the second check");
    assert!(
        asked[1]
            .system
            .clone()
            .unwrap()
            .contains("about one matter")
    );
}

/// A second check that is unusable (here: the reply does not match its schema) confirms
/// nothing, so the verdict stays unrecorded, as it was before spec 0188.
#[tokio::test]
async fn an_unusable_second_check_confirms_nothing() {
    let model = MockChat::new().with_handler(|req: &ChatRequest| {
        let results: Vec<_> = candidates_of(req)
            .into_iter()
            .map(|(i, _)| json!({"index": i, "relation": "contradicts", "explanation": "differ"}))
            .collect();
        // the same shape for the second check: no `same_matter`
        Ok(reply(json!({ "results": results })))
    });
    let w = world_with(model, DetectConfig::default()).await;
    let a = w.subject("Policy", None).await;
    let b = w.subject("Playbook", None).await;
    w.assert(claim(
        a,
        "p",
        "60",
        "Customer data is deleted 60 days after the contract ends",
    ))
    .await;
    let n = w
        .assert(claim(
            b,
            "q",
            "30",
            "Customer data is deleted within 30 days of termination",
        ))
        .await;
    let d = w
        .engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap();
    assert!(d.conflicts.is_empty() && w.conflicts().await.is_empty());
}

/// The second check happens once per pair and not again when a head moved and the findings are
/// applied again; and a pair about one subject needs no second check at all.
#[tokio::test]
async fn same_subject_contradictions_need_no_second_check() {
    let w = world_with(reader(), DetectConfig::default()).await;
    let s = w.subject("Expense policy", None).await;
    w.assert(claim(s, "p", "220", "The hotel limit is $220 a night"))
        .await;
    let n = w
        .assert(claim(s, "q", "250", "The hotel limit is $250 a night"))
        .await;
    w.engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap();
    assert_eq!(w.conflicts().await.len(), 1);
    assert_eq!(w.model.requests().len(), 1);
}

/// Prints what the real model was asked about the pairs and what it answered.
struct Printing(Arc<dyn ChatModel>);

#[async_trait::async_trait]
impl ChatModel for Printing {
    fn info(&self) -> ko_models::ProviderInfo {
        self.0.info()
    }
    async fn chat(
        &self,
        request: ChatRequest,
    ) -> Result<ko_models::ChatResponse, ko_models::ModelError> {
        let content = request.messages[0].content.clone();
        let reply = self.0.chat(request).await?;
        let confirm = content.starts_with("Statement A");
        let head = if confirm {
            content.lines().skip(1).collect::<Vec<_>>().join(" | ")
        } else {
            content.lines().nth(1).unwrap_or_default().to_owned()
        };
        let compact = |j: &serde_json::Value| -> String {
            if confirm {
                j.to_string()
            } else {
                j["results"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter(|r| r["relation"] != "unrelated")
                            .map(|r| {
                                let i = r["index"].as_i64().unwrap_or(-1);
                                let t = candidates_of_text(&content, i);
                                format!("{}:{} ({})", i, r["relation"], t)
                            })
                            .collect::<Vec<_>>()
                            .join("; ")
                    })
                    .unwrap_or_default()
            }
        };
        if let Some(j) = &reply.json {
            println!(
                "REAL {} :: {} => {}",
                if confirm { "confirm" } else { "check" },
                head,
                compact(j)
            );
        }
        Ok(reply)
    }
}

fn candidates_of_text(prompt: &str, idx: i64) -> String {
    prompt
        .lines()
        .find_map(|l| l.strip_prefix(&format!("[{idx}] ")))
        .unwrap_or("?")
        .to_owned()
}

/// The same fixture against the real model. Never run by default: it needs the network. Set
/// `KO_REAL_MODEL=1` and run with `--ignored --nocapture`. The key is a dummy: the session's
/// proxy adds the real one.
#[tokio::test]
#[ignore = "calls a real model"]
async fn real_model_seed_pairs() {
    if std::env::var_os("KO_REAL_MODEL").is_none() {
        return;
    }
    let raw: Arc<dyn ChatModel> = Arc::new(
        ko_models::OpenAiCompatChat::new(
            "https://api.z.ai/api/coding/paas/v4",
            Some("unused".to_owned()),
            "glm-5.4",
        )
        .thinking(Some(false)),
    );
    // Back off on 429, as the server does.
    let chat: Arc<dyn ChatModel> = Arc::new(ko_models::ResilientChat::new(
        raw,
        ko_models::RetryPolicy::default().with_max_concurrency(2),
    ));
    let f = fixture(world_with(MockChat::new(), DetectConfig::default()).await).await;
    let engine = ConflictEngine::new(
        f.w.graph.clone(),
        Arc::new(Printing(chat)),
        DetectConfig::default(),
    );
    let found = run(&f, &engine).await;
    println!("REAL seed contradictions: {}", table(&found));
}

/// The other side of each pair is among the candidates put before the judge for the new claim:
/// selection alone, whatever the judge and the gate then do with the pair.
#[tokio::test]
async fn the_other_side_is_among_the_candidates() {
    let f = fixture(world_with(reader(), DetectConfig::default()).await).await;
    let _ = run(&f, &f.w.engine).await;
    let requests = f.w.model.requests();
    let mut reached: Vec<(&'static str, bool)> = Vec::new();
    for (id, e, n) in &f.cases {
        let (es, ns) = (
            f.w.claim_rec(*e).await.value.statement,
            f.w.claim_rec(*n).await.value.statement,
        );
        let seen = requests.iter().any(|r| {
            r.messages[0].content.lines().nth(1) == Some(ns.as_str())
                && candidates_of(r).iter().any(|(_, t)| *t == es)
        });
        reached.push((id, seen));
    }
    println!("candidates reach the other side: {}", table(&reached));
    assert!(reached.iter().all(|(_, r)| *r), "{}", table(&reached));
}

/// Selection is not in the way here: two documents, the pair is the only candidate, and the
/// judge says they contradict. Before spec 0188 the gate threw the verdict away because the two
/// subjects are not linked and neither statement names the other's subject.
#[tokio::test]
async fn two_documents_that_state_one_fact_differently_conflict() {
    let w = world_with(reader(), DetectConfig::default()).await;
    let policy = w.subject("Security and data retention policy", None).await;
    let playbook = w.subject("Sales playbook", None).await;
    let e = w
        .assert(claim(
            policy,
            "customer_data_after_termination",
            "60",
            "Customer data is deleted 60 days after the contract ends.",
        ))
        .await;
    let n = w
        .assert(claim(
            playbook,
            "deletion",
            "30",
            "On termination we delete customer data within 30 days.",
        ))
        .await;
    let d = w
        .engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap();
    assert_eq!(d.conflicts.len(), 1, "{d:?}");
    assert_eq!(w.conflicts().await[0].value.claims, vec![e, n]);
    assert_eq!(w.questions().await.len(), 1);
    assert_eq!(w.edges(CONTRADICTS, n).await.len(), 1);
}

/// One pair of the fixture against the real model, nothing around it: `KO_REAL_MODEL=1
/// KO_PAIR=C19`. Two calls at most.
#[tokio::test]
#[ignore = "calls a real model"]
async fn real_model_one_pair() {
    let (Some(_), Ok(id)) = (std::env::var_os("KO_REAL_MODEL"), std::env::var("KO_PAIR")) else {
        return;
    };
    let case = CASES.iter().find(|c| c.id == id).unwrap();
    let raw: Arc<dyn ChatModel> = Arc::new(
        ko_models::OpenAiCompatChat::new(
            "https://api.z.ai/api/coding/paas/v4",
            Some("unused".to_owned()),
            "glm-5.4",
        )
        .thinking(Some(false)),
    );
    let chat: Arc<dyn ChatModel> = Arc::new(ko_models::ResilientChat::new(
        raw,
        ko_models::RetryPolicy::default().with_max_concurrency(1),
    ));
    let w = world_with(MockChat::new(), DetectConfig::default()).await;
    let sa = w.subject(case.subject_a, None).await;
    let sb = w.subject(case.subject_b, None).await;
    let e = w.assert(claim(sa, "a", "a", case.a)).await;
    let n = w.assert(claim(sb, "b", "b", case.b)).await;
    let engine = ConflictEngine::new(
        w.graph.clone(),
        Arc::new(Printing(chat)),
        DetectConfig::default(),
    );
    engine.detect(&w.sys(), &main(), &[n], ts()).await.unwrap();
    let found = w
        .conflicts()
        .await
        .iter()
        .any(|c| c.value.claims.contains(&e) && c.value.claims.contains(&n));
    println!("REAL pair {id}: {}", if found { "found" } else { "MISSED" });
}

/// Pairs that must not become conflicts, against the real model: `KO_REAL_MODEL=1`. Each pair is
/// two claims on different subjects, so both the check and the second check apply.
#[tokio::test]
#[ignore = "calls a real model"]
async fn real_model_negatives() {
    if std::env::var_os("KO_REAL_MODEL").is_none() {
        return;
    }
    let pairs: &[(&str, &str, &str, &str)] = &[
        (
            "Expense and travel policy",
            "Hotels are reimbursed up to $220 a night, taxes included, in most cities.",
            "Travel notes",
            "Hotels in New York are reimbursed up to $320 a night.",
        ),
        (
            "Customer A",
            "Account one renews every March.",
            "Customer B",
            "Account two renews every June.",
        ),
        (
            "Plans and pricing",
            "Standard support hours are 09:00 to 17:00 US Central until 2026-06-30.",
            "Support and SLA",
            "Standard support hours are 08:00 to 18:00 US Central from 2026-07-01.",
        ),
        (
            "Engineering handbook",
            "The Ledger service retries a failed export three times.",
            "Support handbook",
            "The Billing service retries a failed export five times.",
        ),
    ];
    let raw: Arc<dyn ChatModel> = Arc::new(
        ko_models::OpenAiCompatChat::new(
            "https://api.z.ai/api/coding/paas/v4",
            Some("unused".to_owned()),
            "glm-5.4",
        )
        .thinking(Some(false)),
    );
    let chat: Arc<dyn ChatModel> = Arc::new(ko_models::ResilientChat::new(
        raw,
        ko_models::RetryPolicy::default().with_max_concurrency(1),
    ));
    for (sa, a, sb, b) in pairs {
        let w = world_with(MockChat::new(), DetectConfig::default()).await;
        let na = w.subject(sa, None).await;
        let nb = w.subject(sb, None).await;
        w.assert(claim(na, "a", "a", a)).await;
        let n = w.assert(claim(nb, "b", "b", b)).await;
        let engine = ConflictEngine::new(
            w.graph.clone(),
            Arc::new(Printing(chat.clone())),
            DetectConfig::default(),
        );
        engine.detect(&w.sys(), &main(), &[n], ts()).await.unwrap();
        println!(
            "REAL negative \"{b}\": {} conflict(s)",
            w.conflicts().await.len()
        );
    }
}

/// Which of the fixture's contradictions have a conflict that holds both sides.
async fn found_now(f: &Fixture) -> Vec<(&'static str, bool)> {
    let conflicts = f.w.conflicts().await;
    f.cases
        .iter()
        .map(|(id, e, n)| {
            let found = conflicts
                .iter()
                .any(|c| c.value.claims.contains(e) && c.value.claims.contains(n));
            (*id, found)
        })
        .collect()
}

/// One pass over what `lower` leaves: the claims in pass order, in batches, each through `detect`
/// (what the worker's batch job runs). `once` is the rule that judges a pair once, from its later
/// statement; without it, as in the first version, a pair is asked from both sides. Returns the
/// contradictions recorded, the batches run and the last claim covered.
async fn pass(
    f: &Fixture,
    lower: ko_conflict::recheck::Lower,
    once: bool,
) -> (usize, usize, Option<ko_conflict::recheck::Mark>) {
    use ko_conflict::recheck::{DEFAULT_BATCH, Scope, claims_in_scope, next_batch};
    let covers = Scope { lower, as_of: ts() };
    let scope = claims_in_scope(&f.w.graph, &f.w.sys(), &main(), &covers)
        .await
        .unwrap();
    let engine = f.w.engine.with_model(f.w.model.clone());
    let engine = if once {
        engine.for_pass(covers)
    } else {
        engine
    };
    let (mut cursor, mut recorded, mut batches) = (None, 0, 0);
    loop {
        let batch = next_batch(&scope, cursor, DEFAULT_BATCH);
        let Some(last) = batch.last().copied() else {
            return (recorded, batches, cursor);
        };
        let ids: Vec<_> = batch.iter().map(|m| m.id).collect();
        let found = engine
            .detect(&f.w.sys(), &main(), &ids, ts())
            .await
            .unwrap();
        recorded += found.contradictions.len();
        batches += 1;
        cursor = Some(last);
    }
}

/// Spec 0199 (`docs/evals/0199-recheck.md`): the same fixture with detection off at save time (the
/// statements are stored and nothing is ever compared), then a re-check pass over what is stored.
/// Same scripted careful reader as above (the 0188 judge); the numbers are printed for the eval.
#[tokio::test]
async fn a_recheck_pass_finds_what_was_never_checked_at_save_time() {
    use ko_conflict::recheck::Lower;
    // The first version of the pass, which asks about a pair from both sides.
    let both = fixture(world_with(reader(), DetectConfig::default()).await).await;
    let (_, _, _) = pass(&both, Lower::Start, false).await;
    let both_calls = both.w.model.requests().len();
    let both_found = found_now(&both).await;
    let both_pairs: usize = both
        .w
        .model
        .requests()
        .iter()
        .map(|r| candidates_of(r).len())
        .sum();

    let f = fixture(world_with(reader(), DetectConfig::default()).await).await;
    let before = found_now(&f).await;
    println!("before the pass: {}", table(&before));
    assert!(before.iter().all(|(_, found)| !*found));
    assert_eq!(f.w.model.requests().len(), 0);

    let (recorded, batches, last) = pass(&f, Lower::Start, true).await;
    let calls = f.w.model.requests().len();
    let after = found_now(&f).await;
    let conflicts = f.w.conflicts().await.len();
    println!("after the pass:  {}", table(&after));
    let pairs: usize =
        f.w.model
            .requests()
            .iter()
            .map(|r| candidates_of(r).len())
            .sum();
    println!("pairs put to the model: {both_pairs} from both sides, {pairs} judged once");
    println!(
        "pair asked from both sides: {both_calls} model calls, {} found; pair judged once: batches {batches}, model calls {calls}, contradictions recorded {recorded}, conflicts {conflicts}",
        both_found.iter().filter(|(_, x)| *x).count()
    );
    assert!(after.iter().all(|(_, found)| *found), "{}", table(&after));
    assert!(calls < both_calls, "{calls} against {both_calls}");
    assert_eq!(
        conflicts, 7,
        "one conflict per matter, as through the save path"
    );

    // The next pass starts after the last statement covered: nothing is new, nothing is asked.
    let last = last.unwrap();
    let (again, _, _) = pass(&f, Lower::After(last), true).await;
    assert_eq!(again, 0);
    assert_eq!(f.w.model.requests().len(), calls, "no model call");
    assert_eq!(f.w.conflicts().await.len(), conflicts);
    // A full pass asks again and still records nothing twice.
    let (full, _, _) = pass(&f, Lower::Start, true).await;
    let full_calls = f.w.model.requests().len() - calls;
    println!("full pass: {full_calls} model calls, {full} recorded");
    assert_eq!(full, 0);
    assert_eq!(f.w.conflicts().await.len(), conflicts);
}
