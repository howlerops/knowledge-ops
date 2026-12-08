//! Spec 0156: the conflicts naming a claim are not read one claim at a time.
//!
//! * The new path (open conflicts read once per run) and the old one (one `nodes_by_prop` on
//!   `claims` per claim, kept behind `with_per_claim_conflict_reads`) give the same conflicts,
//!   edges, questions and model calls on generated tenants (fixed seeds).
//! * The number of conflict reads does not grow with the number of new claims.

#![allow(clippy::unwrap_used)]

mod common;
#[path = "common/logging.rs"]
mod logging;

use std::collections::BTreeSet;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use common::{candidates_of, reply, ts};
use ko_conflict::{ConflictEngine, DetectConfig};
use ko_graph::Graph;
use ko_kernel::*;
use ko_models::MockChat;
use ko_policy::{Authorizer, PolicySet};
use ko_store::{Ref, Store, records_of};
use logging::Logging;
use serde_json::json;
use uuid::Uuid;

/// A small deterministic generator (splitmix64): no randomness without a fixed seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % n as u64).unwrap()
    }
}

fn uid(kind: u128, i: usize) -> Uuid {
    Uuid::from_u128((kind << 100) | (i as u128 + 1))
}

struct Built {
    engine: ConflictEngine,
    store: Arc<Logging>,
    graph: Graph,
    sys: TenantCtx,
    new: Vec<ClaimId>,
    model: Arc<MockChat>,
}

/// "gadget G has size N": two statements about one gadget with different sizes contradict.
fn model() -> MockChat {
    MockChat::new().with_handler(|req| {
        let text = &req.messages[0].content;
        let new = text
            .lines()
            .skip_while(|l| !l.starts_with("New statement:"))
            .nth(1)
            .unwrap_or("")
            .to_owned();
        let split = |s: &str| {
            s.split_once(" has size ")
                .map(|(a, b)| (a.to_owned(), b.to_owned()))
        };
        let results: Vec<_> = candidates_of(req)
            .into_iter()
            .filter(|(_, c)| match (split(&new), split(c)) {
                (Some((g, n)), Some((h, m))) => g == h && n != m,
                _ => false,
            })
            .map(|(i, _)| json!({"index": i, "relation": "contradicts", "explanation": "x"}))
            .collect();
        Ok(reply(json!({ "results": results })))
    })
}

fn claim(id: ClaimId, subject: NodeId, statement: String, at: DateTime<Utc>) -> Claim {
    Claim {
        id,
        subject,
        predicate: "size".into(),
        object: ClaimObject::Value(json!(statement)),
        statement,
        kind: ClaimKind::Fact,
        status: ClaimStatus::Active,
        belief: LogOdds::ZERO,
        confidential: false,
        asserted_at: at,
    }
}

/// A tenant of `subjects` gadgets with 3 to 5 stored claims each and `new_n` more claims
/// (the "new" ones, each about a gadget picked by `seed`). Stored conflicts name two or three
/// claims of one gadget; their status is open, in review, resolved or dismissed, several name
/// the same claim and some claims are in none. Ids are fixed by the seed so that two builds
/// of the same seed hold the same claims and conflicts.
async fn build(seed: u64, subjects: usize, new_n: usize, per_claim: bool) -> Built {
    let store = Arc::new(Logging::default());
    let graph = Graph::new(
        store.clone(),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    );
    let tenant = TenantId::from_uuid(uid(1, seed as usize));
    let admin = Person {
        id: PersonId::from_uuid(uid(2, 0)),
        display_name: "Ada".into(),
        email: None,
        manager: None,
        locale: None,
    };
    let admin_ctx = TenantCtx::new(tenant, Region::new("us-east"), Actor::Person(admin.id));
    graph.bootstrap(&admin_ctx, admin).await.unwrap();
    let sys = TenantCtx::new(tenant, Region::new("us-east"), Actor::System);

    let mut rng = Rng(seed);
    let earlier = ts() - chrono::Duration::days(1);
    let mut tx = graph.tx(&admin_ctx, &BranchName::main()).await.unwrap();
    let src = tx
        .add_source(Record::new(Source {
            id: SourceId::from_uuid(uid(3, 0)),
            kind: SourceKind::Message,
            uri: None,
            content: SourceContent::Inline {
                text: "seed".into(),
                language: "en".into(),
            },
            author: None,
            captured_at: ts(),
        }))
        .unwrap();
    let mut by_subject: Vec<(NodeId, Vec<ClaimId>)> = Vec::new();
    let mut n_claims = 0;
    for s in 0..subjects {
        let subject = NodeId::from_uuid(uid(4, s));
        let mut node = Node {
            id: subject,
            ty: TypeName::new("Doc"),
            props: Default::default(),
            labels: LabelSet::empty(),
            scopes: Default::default(),
        };
        node.props
            .insert("title".into(), json!(format!("gadget {s}")));
        tx.put_node(node).unwrap();
        let mut ids = Vec::new();
        for _ in 0..3 + rng.below(3) {
            let id = ClaimId::from_uuid(uid(5, n_claims));
            let size = rng.below(4);
            tx.assert_claim(
                claim(id, subject, format!("gadget {s} has size {size}"), earlier),
                &[src],
                None,
                &[],
            )
            .unwrap();
            ids.push(id);
            n_claims += 1;
        }
        by_subject.push((subject, ids));
    }
    // Stored conflicts over the stored claims.
    let statuses = [
        ConflictStatus::Open,
        ConflictStatus::InReview,
        ConflictStatus::Resolved,
        ConflictStatus::Dismissed,
    ];
    let mut n_conflicts = 0;
    for (_, ids) in &by_subject {
        for _ in 0..rng.below(3) {
            let first = rng.below(ids.len());
            let second = (first + 1 + rng.below(ids.len() - 1)) % ids.len();
            let mut claims = vec![ids[first], ids[second]];
            if rng.below(3) == 0 {
                let third = rng.below(ids.len());
                if !claims.contains(&ids[third]) {
                    claims.push(ids[third]);
                }
            }
            tx.put(Record::new(Conflict {
                id: ConflictId::from_uuid(uid(6, n_conflicts)),
                claims,
                status: statuses[rng.below(4)].clone(),
                owner: None,
                summary: format!("conflict {n_conflicts}"),
                resolution: None,
                opened_at: earlier,
            }))
            .unwrap();
            n_conflicts += 1;
        }
    }
    let mut new = Vec::new();
    for i in 0..new_n {
        let s = rng.below(subjects);
        let id = ClaimId::from_uuid(uid(7, i));
        tx.assert_claim(
            claim(
                id,
                by_subject[s].0,
                format!("gadget {s} has size {}", 4 + rng.below(3)),
                ts(),
            ),
            &[src],
            None,
            &[],
        )
        .unwrap();
        new.push(id);
    }
    tx.commit_at(Cause::Human, "seed", vec![src], ts())
        .await
        .unwrap();

    let model = Arc::new(model());
    let mut engine = ConflictEngine::new(graph.clone(), model.clone(), DetectConfig::default());
    if per_claim {
        engine = engine.with_per_claim_conflict_reads();
    }
    Built {
        engine,
        store,
        graph,
        sys,
        new,
        model,
    }
}

/// What a tenant holds after the run, without the random ids of what the run made: conflicts as
/// (status, claims) and the contradicts / supports edges between claims.
async fn signature(
    b: &Built,
) -> (
    Vec<(String, BTreeSet<Uuid>)>,
    BTreeSet<(Uuid, Uuid, String)>,
) {
    let store = b.graph.system_store(&b.sys).unwrap();
    let mut conflicts: Vec<(String, BTreeSet<Uuid>)> =
        records_of::<Conflict>(&*store, &b.sys, &Ref::main())
            .await
            .unwrap()
            .into_iter()
            .map(|c| {
                (
                    format!("{:?}", c.value.status),
                    c.value.claims.iter().map(|id| id.as_uuid()).collect(),
                )
            })
            .collect();
    conflicts.sort();
    let mut edges = BTreeSet::new();
    let claims = records_of::<Claim>(&*store, &b.sys, &Ref::main())
        .await
        .unwrap();
    for c in claims {
        for ty in [CONTRADICTS, SUPPORTS] {
            for e in store
                .edges_from(&b.sys, &Ref::main(), c.value.id.into(), Some(ty))
                .await
                .unwrap()
            {
                edges.insert((c.value.id.as_uuid(), e.to.as_uuid(), ty.to_owned()));
            }
        }
    }
    (conflicts, edges)
}

#[tokio::test]
async fn the_new_path_finds_what_the_per_claim_path_finds() {
    for seed in 0..8u64 {
        let (old, new) = (
            build(seed, 6, 20, true).await,
            build(seed, 6, 20, false).await,
        );
        assert_eq!(signature(&old).await, signature(&new).await, "seed {seed}");
        let d_old = old
            .engine
            .detect(&old.sys, &BranchName::main(), &old.new, ts())
            .await
            .unwrap();
        let d_new = new
            .engine
            .detect(&new.sys, &BranchName::main(), &new.new, ts())
            .await
            .unwrap();
        assert_eq!(d_old.conflicts.len(), d_new.conflicts.len(), "seed {seed}");
        assert_eq!(d_old.questions.len(), d_new.questions.len(), "seed {seed}");
        assert_eq!(d_old.supports.len(), d_new.supports.len(), "seed {seed}");
        assert_eq!(d_old.commit.is_some(), d_new.commit.is_some());
        let (sig_old, sig_new) = (signature(&old).await, signature(&new).await);
        assert_eq!(sig_old, sig_new, "after detect, seed {seed}");
        // Something happened: conflicts were opened or extended.
        assert!(!d_new.conflicts.is_empty(), "seed {seed}");

        let s_old = old
            .engine
            .sweep(&old.sys, &BranchName::main(), ts())
            .await
            .unwrap();
        let s_new = new
            .engine
            .sweep(&new.sys, &BranchName::main(), ts())
            .await
            .unwrap();
        assert_eq!(s_old.checks, s_new.checks, "seed {seed}");
        assert_eq!(s_old.joined.len(), s_new.joined.len(), "seed {seed}");
        assert_eq!(
            signature(&old).await,
            signature(&new).await,
            "after sweep, seed {seed}"
        );
        assert_eq!(old.model.requests().len(), new.model.requests().len());
    }
}

fn conflict_reads(calls: &[String]) -> (usize, usize) {
    (
        calls
            .iter()
            .filter(|c| c.as_str() == "nodes_by_prop Conflict claims")
            .count(),
        calls
            .iter()
            .filter(|c| c.as_str() == "nodes_by_prop Conflict status")
            .count(),
    )
}

#[tokio::test]
async fn conflict_reads_do_not_grow_with_the_new_claims() {
    let mut per_n = Vec::new();
    for n in [1usize, 5, 20, 40] {
        let b = build(3, 8, n, false).await;
        b.store.take();
        b.engine
            .detect(&b.sys, &BranchName::main(), &b.new, ts())
            .await
            .unwrap();
        let (claims, status) = conflict_reads(&b.store.take());
        per_n.push((n, claims, status));
        // At most two claims are read one at a time, then the open conflicts once (two reads).
        assert!(claims <= 2, "{n} new claims: {claims} per-claim reads");
        assert!(status <= 2, "{n} new claims: {status} status reads");
    }
    eprintln!("(new claims, per-claim reads, status reads) after: {per_n:?}");

    let mut before = Vec::new();
    for n in [1usize, 5, 20, 40] {
        let b = build(3, 8, n, true).await;
        b.store.take();
        b.engine
            .detect(&b.sys, &BranchName::main(), &b.new, ts())
            .await
            .unwrap();
        let (claims, status) = conflict_reads(&b.store.take());
        before.push((n, claims, status));
    }
    eprintln!("(new claims, per-claim reads, status reads) before: {before:?}");
    let (_, claims_40, _) = before[3];
    assert!(
        claims_40 > 40,
        "the per-claim path reads at least once per claim"
    );
}

/// The sweep reads the open conflicts first, so it needs no read for a claim.
#[tokio::test]
async fn the_sweep_reads_no_conflict_by_claim() {
    let b = build(5, 8, 20, false).await;
    b.engine
        .detect(&b.sys, &BranchName::main(), &b.new, ts())
        .await
        .unwrap();
    b.store.take();
    b.engine
        .sweep(&b.sys, &BranchName::main(), ts())
        .await
        .unwrap();
    let (claims, status) = conflict_reads(&b.store.take());
    assert_eq!(claims, 0);
    assert!(status <= 2);
}

/// A head the run is at is the head it reads: a conflict a commit between two detections added
/// is seen by the second detection (each run reads at its own head).
#[tokio::test]
async fn a_conflict_made_between_two_runs_is_seen() {
    let b = build(2, 4, 6, false).await;
    let (first, second) = b.new.split_at(3);
    let main = BranchName::main();
    b.engine.detect(&b.sys, &main, first, ts()).await.unwrap();
    let reference = build(2, 4, 6, true).await;
    reference
        .engine
        .detect(&reference.sys, &main, first, ts())
        .await
        .unwrap();
    b.engine.detect(&b.sys, &main, second, ts()).await.unwrap();
    reference
        .engine
        .detect(&reference.sys, &main, second, ts())
        .await
        .unwrap();
    assert_eq!(signature(&b).await, signature(&reference).await);
}

#[allow(dead_code)]
fn _store_is_used(_: &dyn Store) {}
