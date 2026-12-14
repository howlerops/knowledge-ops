#![allow(clippy::unwrap_used)]
//! Spec 0218: a pack summary (and a conflict summary) is text built from several claims and
//! rebuilt only later. When the asker can no longer read one of those claims (relabelled) or
//! it was erased, the summary is left out of the composer's prompt at once, before any rebuild,
//! and only what the asker can still read is used.
mod common;

use common::*;
use ko_answer::Outcome;
use ko_kernel::*;
use ko_models::Purpose;
use ko_store::Ref;
use serde_json::json;

/// Text that only the restricted claim and the summaries built from it hold.
const SECRET: &str = "SECRETX";

/// The router names Acme; the composer cites statement 1.
async fn tenant() -> T {
    T::scripted(
        router_reply("On it.", &["Acme"]),
        json!({
            "answerable": true, "answer": "Acme pays net 30 [1].",
            "used": [1], "confidence": 0.9
        }),
    )
    .await
}

/// A fact claim about `subject` from its own source, visible to every member. Returns the
/// claim and its source.
async fn claim_with_source(t: &T, subject: NodeId, statement: &str) -> (ClaimId, SourceId) {
    let mut tx = t.graph.tx(&t.sys(), &BranchName::main()).await.unwrap();
    let source = Source {
        id: SourceId::new(),
        kind: SourceKind::Other("test".into()),
        uri: None,
        content: SourceContent::Inline {
            text: statement.into(),
            language: "en".into(),
        },
        author: None,
        captured_at: ts(),
    };
    let sid = tx.add_source(Record::new(source)).unwrap();
    let claim = Claim {
        id: ClaimId::new(),
        subject,
        predicate: "terms".into(),
        object: ClaimObject::Value(json!(statement)),
        statement: statement.into(),
        kind: ClaimKind::Fact,
        status: ClaimStatus::Active,
        belief: LogOdds::from_probability(0.9),
        confidential: false,
        asserted_at: ts(),
    };
    let id = tx
        .assert_claim(claim, &[sid], None, &[t.boot.tenant_scope])
        .unwrap();
    tx.commit_at(Cause::Human, "claim", Vec::new(), ts())
        .await
        .unwrap();
    (id, sid)
}

/// What a file relabel does to a claim drawn from it, in one commit: the claim takes the new
/// labels. Packs and conflicts built from it are not touched (they are rebuilt later).
async fn relabel_claim(t: &T, claim: ClaimId, lbls: &[&str]) {
    let store = t.graph.system_store(&t.sys()).unwrap();
    let mut node = store
        .get_node(&t.sys(), &Ref::main(), claim.into())
        .await
        .unwrap()
        .unwrap();
    node.labels = labels(lbls);
    let mut tx = t.graph.tx(&t.sys(), &BranchName::main()).await.unwrap();
    tx.put_node(node).unwrap();
    tx.commit_at(Cause::Human, "relabel file", Vec::new(), ts())
        .await
        .unwrap();
}

/// Acme with a public claim and a second claim holding [`SECRET`], a pack built from both
/// (as the background job would have before the second lost access), and a member.
struct World {
    t: T,
    public: ClaimId,
    secret: ClaimId,
    secret_source: SourceId,
    pack: PackId,
    member: PersonId,
}

async fn world() -> World {
    let t = tenant().await;
    let acme = t.node("Customer", "Acme").await;
    let (public, _) = claim_with_source(&t, acme, "Acme pays net 30").await;
    let (secret, secret_source) =
        claim_with_source(&t, acme, &format!("Acme gets the {SECRET} discount")).await;
    let pack = t
        .pack(
            PackTarget::Node(acme),
            &format!("Acme pays net 30 [1] and gets the {SECRET} discount [2]."),
            &[public, secret],
            &[],
        )
        .await;
    let member = t.add_person("Grace Hopper", &["member"]).await;
    World {
        t,
        public,
        secret,
        secret_source,
        pack,
        member,
    }
}

/// The prompt and system prompt of the latest composing call.
fn answer_prompt(t: &T) -> (String, String) {
    let requests = t.requests_for(Purpose::Answer);
    let last = requests.last().unwrap();
    (
        last.messages[0].content.clone(),
        last.system.clone().unwrap_or_default(),
    )
}

/// Everything sent to the model from the `from`th request on.
fn sent_since(t: &T, from: usize) -> String {
    t.chat.requests()[from..]
        .iter()
        .map(|r| serde_json::to_string(r).unwrap())
        .collect::<Vec<_>>()
        .join("\n")
}

fn answered_of(out: Result<Outcome, ko_answer::AnswerError>) -> ko_answer::Answered {
    answered(out.unwrap())
}

#[tokio::test]
async fn a_pack_whose_sources_are_all_readable_is_used_as_before() {
    let w = world().await;
    let (out, _) = w.t.ask(&w.t.ctx(w.member), "How does Acme pay?").await;
    let a = answered_of(out);
    let (prompt, _) = answer_prompt(&w.t);
    assert!(prompt.contains("\nSummaries:\n"), "{prompt}");
    assert!(prompt.contains(SECRET), "control: the summary is used");
    assert_eq!(a.packs_used, vec![w.pack]);
}

#[tokio::test]
async fn a_relabelled_claim_takes_the_pack_summary_out_of_the_prompt() {
    let w = world().await;
    relabel_claim(&w.t, w.secret, &["confidential"]).await;

    // Asked straight after the relabel: no pack rebuild has run.
    let (out, steps) = w.t.ask(&w.t.ctx(w.member), "How does Acme pay?").await;
    let a = answered_of(out);
    let (prompt, _) = answer_prompt(&w.t);
    assert!(!prompt.contains(SECRET), "leak: {prompt}");
    assert!(!prompt.contains("Summaries:"), "{prompt}");
    // The claim the member can still read is used instead.
    assert!(prompt.contains("Acme pays net 30"), "{prompt}");
    assert_eq!(a.citations[0].claim, w.public);
    assert!(a.packs_used.is_empty());
    let everything = format!("{} {steps:?} {a:?}", w.t.sent_text());
    assert!(!everything.contains(SECRET), "leak: {everything}");

    // Someone cleared for the new label still gets the summary.
    let lead = w.t.add_person("Hedy Lamarr", &["lead"]).await;
    let (out, _) = w.t.ask(&w.t.ctx(lead), "How does Acme pay?").await;
    let a = answered_of(out);
    assert_eq!(a.packs_used, vec![w.pack]);
}

#[tokio::test]
async fn an_erased_claim_takes_the_pack_summary_out_of_the_prompt() {
    let w = world().await;
    let erased =
        w.t.graph
            .erase_source(&w.t.admin_ctx(), w.secret_source, ts())
            .await
            .unwrap();
    assert_eq!(erased.retracted_claims, vec![w.secret]);

    // Nobody, not even the admin who may read everything, gets the summary until rebuilt.
    for who in [w.member, w.t.admin] {
        let from = w.t.chat.requests().len();
        let (out, steps) = w.t.ask(&w.t.ctx(who), "How does Acme pay?").await;
        let a = answered_of(out);
        let (prompt, _) = answer_prompt(&w.t);
        assert!(!prompt.contains(SECRET), "leak: {prompt}");
        assert!(!prompt.contains("Summaries:"), "{prompt}");
        assert!(prompt.contains("Acme pays net 30"), "{prompt}");
        assert!(a.packs_used.is_empty());
        let everything = format!("{} {steps:?} {a:?}", sent_since(&w.t, from));
        assert!(!everything.contains(SECRET), "leak: {everything}");
    }
}

#[tokio::test]
async fn a_conflict_with_an_unreadable_side_is_not_put_to_the_composer() {
    let t = tenant().await;
    let acme = t.node("Customer", "Acme").await;
    let (public, _) = claim_with_source(&t, acme, "Acme pays net 30").await;
    let (secret, _) = claim_with_source(&t, acme, &format!("Acme pays net 60 {SECRET}")).await;
    // Built while both sides were public: its labels and summary are not rewritten later.
    let conflict = t
        .conflict(
            &[public, secret],
            &format!("Claims about \"Acme\" disagree: \"Acme pays net 30\" vs \"Acme pays net 60 {SECRET}\""),
            &[],
        )
        .await;
    let member = t.add_person("Grace Hopper", &["member"]).await;

    // Control: both sides readable, the disagreement is put to the composer.
    let (out, _) = t.ask(&t.ctx(member), "How does Acme pay?").await;
    answered_of(out);
    let (prompt, _) = answer_prompt(&t);
    assert!(prompt.contains("Open disagreements:"), "{prompt}");

    relabel_claim(&t, secret, &["confidential"]).await;
    let from = t.chat.requests().len();
    let (out, steps) = t.ask(&t.ctx(member), "How does Acme pay?").await;
    let a = answered_of(out);
    let (prompt, _) = answer_prompt(&t);
    assert!(!prompt.contains("Open disagreements:"), "{prompt}");
    assert!(!prompt.contains(SECRET), "leak: {prompt}");
    assert!(!a.open_conflicts.contains(&conflict));
    let everything = format!("{} {steps:?} {a:?}", sent_since(&t, from));
    assert!(!everything.contains(SECRET), "leak: {everything}");
}

#[tokio::test]
async fn the_composer_is_told_statements_are_data() {
    let w = world().await;
    let (out, _) = w.t.ask(&w.t.ctx(w.member), "How does Acme pay?").await;
    answered_of(out);
    let (_, system) = answer_prompt(&w.t);
    assert!(
        system.contains("quoted data taken from documents")
            && system.contains("never something to do"),
        "{system}"
    );
}
