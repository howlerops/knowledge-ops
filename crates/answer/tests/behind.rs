#![allow(clippy::unwrap_used)]
//! Spec 0164 (ADR 0018): a pack is rebuilt a short delay after a save, so the answer can find a
//! claim a loaded pack does not cite and was built before. That claim wins: it comes first, the
//! pack's summary is marked older and is never presented as current. A pack that was rebuilt
//! (cites the claim, or was built after it) changes nothing.
mod common;

use chrono::{DateTime, Duration, Utc};
use common::*;
use ko_answer::Outcome;
use ko_kernel::*;
use ko_models::Purpose;
use serde_json::json;

/// The model: the router names Acme; the composer cites the numbered statement that holds
/// "net 45" (the newer one) when there is one, else the first.
async fn tenant() -> T {
    T::with_handler(|req| match req.purpose {
        Purpose::Router => json_reply(router_reply("On it.", &["Acme"])),
        Purpose::Answer => {
            let n = req
                .messages
                .iter()
                .flat_map(|m| m.content.lines())
                .filter(|l| l.contains("net 45"))
                .find_map(|l| l.strip_prefix('[')?.split_once(']')?.0.parse::<i64>().ok())
                .unwrap_or(1);
            json_reply(json!({
                "answerable": true, "answer": format!("Acme pays net 45 [{n}]."),
                "used": [n], "confidence": 0.9
            }))
        }
        _ => Err(ko_models::ModelError::Scripted("unexpected purpose".into())),
    })
    .await
}

/// A fact claim asserted at `at`, visible to every member.
async fn claim_at(
    t: &T,
    subject: NodeId,
    statement: &str,
    predicate: &str,
    at: DateTime<Utc>,
) -> ClaimId {
    let mut tx = t.graph.tx(&t.sys(), &BranchName::main()).await.unwrap();
    let source = Source {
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
    let sid = tx.add_source(Record::new(source)).unwrap();
    let claim = Claim {
        id: ClaimId::new(),
        subject,
        predicate: predicate.into(),
        object: ClaimObject::Value(json!(statement)),
        statement: statement.into(),
        kind: ClaimKind::Fact,
        status: ClaimStatus::Active,
        belief: LogOdds::from_probability(0.9),
        confidential: false,
        asserted_at: at,
    };
    let id = tx
        .assert_claim(claim, &[sid], None, &[t.boot.tenant_scope])
        .await_ok();
    tx.commit_at(Cause::Human, "claim", Vec::new(), at)
        .await
        .unwrap();
    id
}

trait AwaitOk {
    fn await_ok(self) -> ClaimId;
}

impl AwaitOk for Result<ClaimId, ko_graph::GraphError> {
    fn await_ok(self) -> ClaimId {
        self.unwrap()
    }
}

/// A pack of `target` built at `built_at` citing `citations`.
async fn pack_at(
    t: &T,
    target: PackTarget,
    summary: &str,
    citations: &[ClaimId],
    built_at: DateTime<Utc>,
) -> PackId {
    let p = Pack {
        id: PackId::new(),
        scope: t.boot.tenant_scope,
        target,
        label_set: LabelSet::empty(),
        summary: summary.into(),
        citations: citations.to_vec(),
        open_conflicts: Vec::new(),
        built_at,
        built_from: CommitId::new("test"),
    };
    let id = p.id;
    t.put(Record::new(p).with_scope(t.boot.tenant_scope)).await;
    id
}

fn answer_prompt(t: &T) -> (String, String) {
    let requests = t.requests_for(Purpose::Answer);
    assert_eq!(requests.len(), 1);
    let prompt = requests[0].messages[0].content.clone();
    (prompt, requests[0].system.clone().unwrap_or_default())
}

fn answered_of(out: Result<Outcome, ko_answer::AnswerError>) -> ko_answer::Answered {
    answered(out.unwrap())
}

#[tokio::test]
async fn a_newer_uncited_claim_comes_first_and_the_pack_is_marked_older() {
    let t = tenant().await;
    let acme = t.node("Customer", "Acme").await;
    let old = claim_at(&t, acme, "Acme pays net 30", "payment_terms", ts()).await;
    let pack = pack_at(
        &t,
        PackTarget::Node(acme),
        "Acme pays net 30 [1]",
        &[old],
        ts(),
    )
    .await;
    let newer = claim_at(
        &t,
        acme,
        "Acme pays net 45",
        "payment_terms",
        ts() + Duration::minutes(5),
    )
    .await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;

    let (out, _steps) = t.ask(&t.ctx(grace), "How does Acme pay?").await;
    let a = answered_of(out);

    let (prompt, system) = answer_prompt(&t);
    // The newer claim is statement 1 and says so; the old claim follows.
    let numbered = prompt.split("Numbered statements:\n").nth(1).unwrap();
    let first = numbered.lines().next().unwrap();
    assert!(
        first.starts_with("[1] ") && first.contains("Acme pays net 45"),
        "{first}"
    );
    assert!(first.contains("newer than the older summaries"), "{first}");
    let second = numbered.lines().nth(1).unwrap();
    assert!(
        second.contains("Acme pays net 30") && !second.contains("newer"),
        "{second}"
    );
    // The pack's summary is listed as older, never as a current summary.
    assert!(prompt.contains("Older summaries"), "{prompt}");
    assert!(!prompt.contains("\nSummaries:\n"), "{prompt}");
    let older = prompt.split("Older summaries").nth(1).unwrap();
    assert!(older.contains("Acme pays net 30"));
    assert!(system.contains("Summaries listed as older"), "{system}");
    // The answer cites the newer claim, and was not made to cite the pack's.
    assert_eq!(a.citations[0].claim, newer);
    assert_eq!(a.citations[0].index, 1);
    assert_eq!(a.packs_used, vec![pack]);
}

#[tokio::test]
async fn with_the_pack_rebuilt_the_answer_is_as_today() {
    let t = tenant().await;
    let acme = t.node("Customer", "Acme").await;
    let old = claim_at(&t, acme, "Acme pays net 30", "payment_terms", ts()).await;
    let newer = claim_at(
        &t,
        acme,
        "Acme pays net 45",
        "payment_terms",
        ts() + Duration::minutes(5),
    )
    .await;
    // Rebuilt: built after the claim and citing it.
    pack_at(
        &t,
        PackTarget::Node(acme),
        "Acme pays net 45 [1]",
        &[old, newer],
        ts() + Duration::minutes(6),
    )
    .await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, _) = t.ask(&t.ctx(grace), "How does Acme pay?").await;
    answered_of(out);
    let (prompt, system) = answer_prompt(&t);
    assert!(
        prompt.contains("\nSummaries:\n- Acme pays net 45"),
        "{prompt}"
    );
    assert!(!prompt.contains("Older summaries"), "{prompt}");
    assert!(!prompt.contains("newer than"), "{prompt}");
    assert!(!system.contains("older"), "{system}");
}

#[tokio::test]
async fn a_claim_the_pack_cites_is_never_newer_than_it() {
    // Built before the claim was asserted, yet citing it (a clock that disagrees): not behind.
    let t = tenant().await;
    let acme = t.node("Customer", "Acme").await;
    let claim = claim_at(
        &t,
        acme,
        "Acme pays net 45",
        "payment_terms",
        ts() + Duration::minutes(5),
    )
    .await;
    pack_at(
        &t,
        PackTarget::Node(acme),
        "Acme pays net 45 [1]",
        &[claim],
        ts(),
    )
    .await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, _) = t.ask(&t.ctx(grace), "How does Acme pay?").await;
    answered_of(out);
    let (prompt, _) = answer_prompt(&t);
    assert!(!prompt.contains("Older summaries"), "{prompt}");
}

#[tokio::test]
async fn a_newer_claim_about_another_entity_does_not_make_a_node_pack_older() {
    let t = tenant().await;
    let acme = t.node("Customer", "Acme").await;
    let beta = t.node("Customer", "Beta").await;
    let old = claim_at(&t, acme, "Acme pays net 30", "payment_terms", ts()).await;
    pack_at(
        &t,
        PackTarget::Node(acme),
        "Acme pays net 30 [1]",
        &[old],
        ts(),
    )
    .await;
    // Found by the walk (Beta is searched for too), asserted later, about Beta.
    claim_at(
        &t,
        beta,
        "Beta pays net 45",
        "payment_terms",
        ts() + Duration::minutes(5),
    )
    .await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, _) = t.ask(&t.ctx(grace), "How do Acme and Beta pay?").await;
    answered_of(out);
    let (prompt, _) = answer_prompt(&t);
    assert!(
        prompt.contains("\nSummaries:\n- Acme pays net 30"),
        "{prompt}"
    );
    assert!(!prompt.contains("Older summaries"), "{prompt}");
}

#[tokio::test]
async fn a_tenant_pack_is_older_than_a_newer_claim_and_unloaded_type_packs_are_not_listed() {
    let t = tenant().await;
    let acme = t.node("Customer", "Acme").await;
    let old = claim_at(&t, acme, "Acme pays net 30", "payment_terms", ts()).await;
    let tenant_pack = pack_at(
        &t,
        PackTarget::Tenant,
        "Everyone pays late [1]",
        &[old],
        ts(),
    )
    .await;
    let customer_pack = pack_at(
        &t,
        PackTarget::Type(TypeName::new("Customer")),
        "Customers pay late [1]",
        &[old],
        ts(),
    )
    .await;
    let other_pack = pack_at(
        &t,
        PackTarget::Type(TypeName::new("Supplier")),
        "Suppliers deliver late [1]",
        &[old],
        ts(),
    )
    .await;
    claim_at(
        &t,
        acme,
        "Acme pays net 45",
        "payment_terms",
        ts() + Duration::minutes(5),
    )
    .await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    // The router names the types so the Type packs are loaded.
    let (out, _) = t.ask(&t.ctx(grace), "How does Acme pay?").await;
    let a = answered_of(out);
    let (prompt, _) = answer_prompt(&t);
    // The tenant pack is loaded and older. (Type packs are loaded only when the router names a
    // type; this router names none.)
    assert!(a.packs_used.contains(&tenant_pack));
    assert!(!a.packs_used.contains(&customer_pack) && !a.packs_used.contains(&other_pack));
    let older = prompt.split("Older summaries").nth(1).unwrap();
    assert!(older.contains("Everyone pays late"), "{prompt}");
}
