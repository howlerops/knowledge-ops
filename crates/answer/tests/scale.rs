//! Spec 0054 part A: a named subject is still found in a tenant with real volume.
//!
//! One tenant: fifteen similarly named customers with three claims each, sixty unrelated
//! (and newer, and more believed) claims, and one open conflict on the oldest customer. The
//! tenant pack is built by the real pack builder, so it carries what packs really carry.

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use common::*;
use ko_answer::{Answered, Outcome, ToolName};
use ko_kernel::*;
use ko_models::{ChatRequest, ChatResponse, MockChat, ModelError, Purpose, Usage};
use ko_packs::{PackBuilder, PackConfig, PackKey};
use serde_json::json;

const CUSTOMERS: [&str; 15] = [
    "Tailwind Traders",
    "Tailwind Foods",
    "Tailwind Logistics",
    "Bluebird Bakery",
    "Bluebird Bank",
    "Bluebird Bikes",
    "Maple Leaf Foods",
    "Maple Leaf Farms",
    "Maple Leaf Paper",
    "Granite Peak Mining",
    "Granite Peak Outfitters",
    "Redwood Trading",
    "Redwood Timber",
    "Redwood Telecom",
    "Silverline Foods",
];

/// Names the scripted router and composer look for: the customers and one entity whose name
/// extends what people say ("Zenith Logistics contract").
fn known_names() -> impl Iterator<Item = &'static str> {
    CUSTOMERS.iter().copied().chain(["Zenith Logistics"])
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// The line of the prompt that starts with `prefix`, without it.
fn line_after<'a>(prompt: &'a str, prefix: &str) -> Option<&'a str> {
    prompt.lines().find_map(|l| l.strip_prefix(prefix))
}

/// Numbered statements of an answer prompt: (number, text after the probability).
fn numbered(prompt: &str) -> Vec<(i64, String)> {
    let Some((_, rest)) = prompt.split_once("Numbered statements:\n") else {
        return Vec::new();
    };
    rest.lines()
        .filter_map(|l| {
            let l = l.strip_prefix('[')?;
            let (n, text) = l.split_once("] ")?;
            let (_, statement) = text.split_once(") ")?;
            Some((n.parse().ok()?, statement.to_owned()))
        })
        .collect()
}

fn reply(v: serde_json::Value) -> Result<ChatResponse, ModelError> {
    Ok(ChatResponse {
        text: String::new(),
        json: Some(v),
        usage: Usage::default(),
        model: "mock".into(),
    })
}

/// A scripted model. The router finds the customers named in the message; the composer cites
/// the first `cite_first` numbered statements that name one of them (all of them when 0), and
/// says "not answerable" when none does. `Purpose::Summary` writes a fixed summary.
fn model(cite_first: usize) -> impl Fn(&ChatRequest) -> Result<ChatResponse, ModelError> {
    move |req| {
        let prompt = &req.messages[0].content;
        match req.purpose {
            Purpose::Router => {
                let question = line_after(prompt, "Question: ").unwrap_or_default();
                // The shape a real router returns (captured from gpt-5.4-mini): the named
                // entity first, then generic phrases of the question's topic that match many
                // stored statements as well as they match the entity's own.
                let mut terms: Vec<&str> = known_names().filter(|c| question.contains(c)).collect();
                if question.contains("payment terms") {
                    terms.extend(["payment terms", "customer account"]);
                }
                if question.contains("renew") {
                    terms.extend(["renewal date", "renews"]);
                }
                reply(json!({
                    "ack": "One moment.", "plan": "answer", "clarifying_question": null,
                    "search_terms": terms, "types": []
                }))
            }
            Purpose::Answer => {
                let question = line_after(prompt, "Question: ").unwrap_or_default();
                let asked: Vec<&str> = known_names().filter(|c| question.contains(c)).collect();
                let mut used: Vec<i64> = numbered(prompt)
                    .into_iter()
                    .filter(|(_, s)| asked.iter().any(|c| s.contains(c)))
                    .map(|(n, _)| n)
                    .collect();
                if cite_first > 0 {
                    used.truncate(cite_first);
                }
                if used.is_empty() {
                    return reply(json!({
                        "answerable": false, "answer": "Nothing recorded.", "used": [],
                        "confidence": 0.9
                    }));
                }
                reply(json!({
                    "answerable": true, "answer": "From the record [1].", "used": used,
                    "confidence": 0.9
                }))
            }
            Purpose::Summary => reply(json!({
                "summary": "Overview of what we know [1] and [2]. Renewals fall through the year."
            })),
            _ => Err(ModelError::Scripted("unexpected purpose".into())),
        }
    }
}

struct Big {
    t: T,
    base: DateTime<Utc>,
    nodes: Vec<NodeId>,
    /// The two sides of the open conflict on customer 0.
    conflict: ConflictId,
    sides: [ClaimId; 2],
    grace: PersonId,
}

impl Big {
    #[allow(clippy::too_many_arguments)]
    async fn claim(
        &self,
        subject: NodeId,
        predicate: &str,
        statement: &str,
        p: f64,
        at: DateTime<Utc>,
    ) -> ClaimId {
        let mut tx = self
            .t
            .graph
            .tx(&self.t.sys(), &BranchName::main())
            .await
            .unwrap();
        let src = Source {
            id: SourceId::new(),
            kind: SourceKind::Other("test".into()),
            uri: None,
            content: SourceContent::Inline {
                text: "x".into(),
                language: "en".into(),
            },
            author: None,
            captured_at: at,
        };
        let sid = tx.add_source(Record::new(src)).unwrap();
        let claim = Claim {
            id: ClaimId::new(),
            subject,
            predicate: predicate.into(),
            object: ClaimObject::Value(json!(statement)),
            statement: statement.into(),
            kind: ClaimKind::Fact,
            status: ClaimStatus::Active,
            belief: LogOdds::from_probability(p),
            confidential: false,
            asserted_at: at,
        };
        let scope = self.t.boot.tenant_scope;
        let id = tx.assert_claim(claim, &[sid], None, &[scope]).unwrap();
        tx.commit_at(Cause::Human, "claim", Vec::new(), at)
            .await
            .unwrap();
        id
    }

    /// Builds the tenant pack with the real builder.
    async fn build_tenant_pack(&self) {
        let builder = PackBuilder::new(
            self.t.graph.clone(),
            Arc::new(MockChat::new().with_handler(model(0))),
            PackConfig::default(),
        );
        builder
            .build(
                &self.t.sys(),
                &PackKey {
                    scope: self.t.boot.tenant_scope,
                    target: PackTarget::Tenant,
                    profile: LabelSet::empty(),
                },
                self.base + Duration::days(400),
            )
            .await
            .unwrap()
            .unwrap();
    }

    async fn ask(
        &self,
        q: &str,
    ) -> (
        Result<Outcome, ko_answer::AnswerError>,
        Vec<ko_answer::Step>,
    ) {
        self.t.ask(&self.t.ctx(self.grace), q).await
    }
}

async fn big_tenant(cite_first: usize) -> Big {
    let t = T::with_handler(model(cite_first)).await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let base = ts();
    let mut big = Big {
        t,
        base,
        nodes: Vec::new(),
        conflict: ConflictId::new(),
        sides: [ClaimId::new(), ClaimId::new()],
        grace,
    };
    // What earlier work left in the tenant: older claims that use the same words as the
    // question ("payment terms", "renews"). A search for those words ties with a customer's own
    // claims and, by id, ranks the older ones first.
    for k in 0..40 {
        let early = big
            .t
            .node("Customer", &format!("Pioneer Works {}", k % 8))
            .await;
        big.claim(
            early,
            &format!("early_{k}"),
            &format!(
                "Pioneer Works {} has payment terms of net 30 and renews every May, item {k}",
                k % 8
            ),
            0.9,
            base - Duration::days(100 - k),
        )
        .await;
    }
    // Customers, oldest first; customer 0 carries the open conflict (two beliefs lowered by it).
    for (i, name) in CUSTOMERS.iter().enumerate() {
        let node = big.t.node("Customer", name).await;
        big.nodes.push(node);
        let at = base + Duration::days(i as i64);
        if i == 0 {
            let a = big
                .claim(
                    node,
                    "payment_terms",
                    &format!("{name} has payment terms of net 30"),
                    0.35,
                    at,
                )
                .await;
            let b = big
                .claim(
                    node,
                    "payment_terms",
                    &format!("{name} has payment terms of net 60"),
                    0.35,
                    at,
                )
                .await;
            big.sides = [a, b];
            big.conflict = big
                .t
                .conflict(&[a, b], "Payment terms for Tailwind Traders disagree", &[])
                .await;
        } else {
            big.claim(
                node,
                "payment_terms",
                &format!("{name} has payment terms of net {}", 30 + 15 * (i % 3)),
                0.8,
                at,
            )
            .await;
        }
        big.claim(
            node,
            "renewal",
            &format!("{name} renews every {}", MONTHS[i % 12]),
            0.8,
            at,
        )
        .await;
        big.claim(
            node,
            "rebate",
            &format!("{name} gets a {} percent rebate", 2 + i % 4),
            0.8,
            at,
        )
        .await;
    }
    // Sixty unrelated claims: newer and better believed, phrased much like the question.
    for k in 0..60 {
        let supplier = big
            .t
            .node("Supplier", &format!("Zeta Supplies {}", k % 6))
            .await;
        big.claim(
            supplier,
            &format!("terms_{k}"),
            &format!(
                "Zeta Supplies {} has payment terms of net 30 for batch {k}",
                k % 6
            ),
            0.95,
            base + Duration::days(200 + k),
        )
        .await;
    }
    big.build_tenant_pack().await;
    big
}

fn answered_citing(out: Result<Outcome, ko_answer::AnswerError>) -> Answered {
    match out.unwrap() {
        Outcome::Answered(a) => a,
        other => panic!("expected an answer, got {other:?}"),
    }
}

#[tokio::test]
async fn a_named_subject_is_answered_from_its_own_claims_in_a_large_tenant() {
    let big = big_tenant(0).await;
    for index in [0, 14] {
        let name = CUSTOMERS[index];
        let (out, _) = big
            .ask(&format!("What are the payment terms for {name}?"))
            .await;
        let a = answered_citing(out);
        assert!(!a.citations.is_empty(), "{name}");
        assert!(
            a.citations.iter().all(|c| c.statement.contains(name)),
            "{name}: {:?}",
            a.citations
        );
        assert!(
            a.citations
                .iter()
                .any(|c| c.statement.contains("payment terms")),
            "{name}"
        );
    }
}

#[tokio::test]
async fn the_walk_reads_seeds_even_when_packs_are_rich() {
    let big = big_tenant(0).await;
    // Packs alone already outweigh the stopping rule: the pack is background only.
    let name = CUSTOMERS[14];
    let (out, steps) = big
        .ask(&format!("What are the payment terms for {name}?"))
        .await;
    let a = answered_citing(out);
    assert!(!a.packs_used.is_empty(), "a pack was loaded");
    assert!(tools(&steps).contains(&ToolName::LoadPack));
    assert!(tools(&steps).contains(&ToolName::WalkGraph));
    // All three of the customer's own claims reached the composer, ahead of pack-only claims.
    let sent = &big.t.requests_for(Purpose::Answer)[0].messages[0].content;
    let list = numbered(sent);
    let own: Vec<usize> = list
        .iter()
        .enumerate()
        .filter(|(_, (_, s))| s.contains(name))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(own.len(), 3, "{list:?}");
    // Claims about the question's subjects (the name matches several customers) come before
    // anything only a pack cites.
    let first_pack_only = list
        .iter()
        .position(|(_, s)| s.contains("Zeta Supplies"))
        .unwrap();
    assert!(
        own.iter().all(|i| *i < first_pack_only),
        "own claims come first: {list:?}"
    );
}

#[tokio::test]
async fn an_open_conflict_on_the_subject_is_attached_in_a_large_tenant() {
    let big = big_tenant(0).await;
    let name = CUSTOMERS[0];
    let (out, _) = big
        .ask(&format!("What are the payment terms for {name}?"))
        .await;
    let a = answered_citing(out);
    assert_eq!(a.open_conflicts, vec![big.conflict]);
    assert!(a.citations.iter().any(|c| big.sides.contains(&c.claim)));
    let sent = &big.t.requests_for(Purpose::Answer)[0].messages[0].content;
    assert!(sent.contains("Open disagreements:"), "{sent}");
    assert!(sent.contains("Payment terms for Tailwind Traders disagree"));
}

#[tokio::test]
async fn a_comparative_question_cites_both_subjects_and_no_third() {
    // The composer cites the first six statements: ranking decides who is cited.
    let big = big_tenant(6).await;
    let (a, b) = (CUSTOMERS[12], CUSTOMERS[11]);
    let (out, _) = big
        .ask(&format!("Which has the longer payment terms, {a} or {b}?"))
        .await;
    let ans = answered_citing(out);
    let about = |name: &str| ans.citations.iter().any(|c| c.statement.contains(name));
    assert!(about(a) && about(b), "{:?}", ans.citations);
    for c in &ans.citations {
        assert!(
            c.statement.contains(a) || c.statement.contains(b),
            "a third subject was cited: {}",
            c.statement
        );
    }
}

#[tokio::test]
async fn pack_summary_markers_do_not_collide_with_statement_numbers() {
    let big = big_tenant(0).await;
    let name = CUSTOMERS[3];
    let (out, _) = big
        .ask(&format!("What are the payment terms for {name}?"))
        .await;
    answered_citing(out);
    let sent = &big.t.requests_for(Purpose::Answer)[0].messages[0].content;
    let summaries = sent
        .split_once("Summaries:\n")
        .and_then(|(_, r)| r.split_once("\nNumbered statements:"))
        .map(|(s, _)| s)
        .unwrap();
    assert!(
        summaries.contains("Overview of what we know"),
        "{summaries}"
    );
    assert!(
        !summaries.contains("[1]") && !summaries.contains("[2]"),
        "{summaries}"
    );
}

#[tokio::test]
async fn a_name_that_shares_words_with_siblings_is_answered_from_its_own_claims() {
    // "Maple Leaf Farms" next to Maple Leaf Foods and Maple Leaf Paper, with the router's
    // generic phrases ("renewal date", "renews") matching forty older statements as well.
    let big = big_tenant(0).await;
    let name = "Maple Leaf Farms";
    let (out, _) = big.ask(&format!("When does {name} renew?")).await;
    let a = answered_citing(out);
    assert!(
        a.citations.iter().all(|c| c.statement.contains(name)),
        "{:?}",
        a.citations
    );
    assert!(a.citations.iter().any(|c| c.statement.contains("renews")));
}

#[tokio::test]
async fn an_entity_whose_name_extends_the_asked_name_is_a_seed() {
    // What the real model did when the ontology had a contract type: the entity is named
    // "Zenith Logistics contract", the question says "Zenith Logistics".
    let big = big_tenant(0).await;
    let node = big.t.node("Customer", "Zenith Logistics contract").await;
    let at = big.base + Duration::days(300);
    big.claim(
        node,
        "payment_terms",
        "Zenith Logistics has payment terms of net 30.",
        0.9,
        at,
    )
    .await;
    big.claim(
        node,
        "platform_fee",
        "Zenith Logistics pays an annual platform fee of 12,000 euros.",
        0.9,
        at,
    )
    .await;
    let (out, _) = big
        .ask("What are the payment terms of Zenith Logistics?")
        .await;
    let a = answered_citing(out);
    assert!(
        a.citations
            .iter()
            .all(|c| c.statement.contains("Zenith Logistics")),
        "{:?}",
        a.citations
    );
    assert!(!a.citations.is_empty());
}
