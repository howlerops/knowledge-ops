//! Spec 0156: the conflicts naming a claim are not read one claim at a time.
//!
//! * Equivalence: on generated tenants (fixed seeds) the packs built with the open conflicts read
//!   once and carried (the new path) are the packs built with one `claims` read per claim (the
//!   old path, behind `with_per_claim_conflict_reads`): same citations, same open conflicts, same
//!   prompts sent to the model, after every change.
//! * Counted reads: the number of conflict reads for a subject with 50 claims does not grow with
//!   the claims, and is carried from pack to pack.
//! * What a commit between two packs of one job did is seen by the second pack; a head the log
//!   cannot connect to forces a fresh read; tenants stay apart.

#![allow(clippy::unwrap_used)]

mod common;
#[path = "common/logging.rs"]
mod logging;

use std::sync::Arc;

use common::*;
use ko_graph::Graph;
use ko_kernel::*;
use ko_models::{ChatResponse, MockChat, Usage};
use ko_packs::{PackBuilder, PackConfig, PackKey};
use ko_policy::{Authorizer, PolicySet};
use ko_store::{Ref, Store};
use logging::Logging;
use uuid::Uuid;

/// A small deterministic generator (splitmix64).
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

struct W {
    t: T,
    store: Arc<Logging>,
    scope: ScopeId,
    subjects: Vec<NodeId>,
    claims: Vec<(ClaimId, usize)>,
    conflicts: Vec<Conflict>,
    rng: Rng,
}

fn conflicts_of_reads(calls: &[String]) -> (usize, usize) {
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

/// A tenant on a logging store with a role cleared for `x` (so the profiles are `{}` and `{x}`).
async fn tenant(per_claim: bool, tenant: TenantId) -> (T, Arc<Logging>) {
    let store = Arc::new(Logging::default());
    let graph = Graph::new(
        store.clone(),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    );
    let admin = Person {
        id: PersonId::from_uuid(uid(2, 0)),
        display_name: "Ada".into(),
        email: None,
        manager: None,
        locale: None,
    };
    let admin_id = admin.id;
    let boot = graph
        .bootstrap(&ctx_for(tenant, Actor::Person(admin_id)), admin)
        .await
        .unwrap();
    let model = Arc::new(MockChat::new().with_handler(|_| {
        Ok(ChatResponse {
            text: String::new(),
            json: Some(serde_json::json!({ "summary": "Summary [1]" })),
            usage: Usage::default(),
            model: "mock".into(),
        })
    }));
    let mut builder = PackBuilder::new(graph.clone(), model.clone(), PackConfig::default());
    if per_claim {
        builder = builder.with_per_claim_conflict_reads();
    }
    let t = T {
        graph,
        tenant,
        boot,
        admin: admin_id,
        model,
        builder,
    };
    t.role("analyst", &["x"]).await;
    (t, store)
}

impl W {
    async fn claim_tx(&mut self, subject: usize, predicate: String, p: f64, label: bool) {
        let n = self.claims.len();
        let id = ClaimId::from_uuid(uid(5, n));
        let mut tx = self
            .t
            .graph
            .tx(&self.t.sys(), &BranchName::main())
            .await
            .unwrap();
        let src = tx
            .add_source(
                Record::new(Source {
                    id: SourceId::from_uuid(uid(3, n)),
                    kind: SourceKind::Other("test".into()),
                    uri: None,
                    content: SourceContent::Inline {
                        text: "x".into(),
                        language: "en".into(),
                    },
                    author: None,
                    captured_at: ts(),
                })
                .with_labels(labels(if label { &["x"] } else { &[] })),
            )
            .unwrap();
        tx.assert_claim(
            Claim {
                id,
                subject: self.subjects[subject],
                predicate,
                object: ClaimObject::Value(serde_json::json!(n)),
                statement: format!("statement {n} about subject {subject}"),
                kind: ClaimKind::Fact,
                status: ClaimStatus::Active,
                belief: LogOdds::from_probability(p),
                confidential: false,
                asserted_at: ts(),
            },
            &[src],
            None,
            &[self.scope],
        )
        .unwrap();
        tx.commit_at(Cause::Human, "claim", Vec::new(), ts())
            .await
            .unwrap();
        self.claims.push((id, subject));
    }

    /// A conflict over `n` claims of one subject (a claim may be in several conflicts).
    fn conflict_over(&mut self, subject: usize, n: usize, status: ConflictStatus) -> Conflict {
        let of: Vec<ClaimId> = self
            .claims
            .iter()
            .filter(|(_, s)| *s == subject)
            .map(|(c, _)| *c)
            .collect();
        let mut claims = Vec::new();
        while claims.len() < n.min(of.len()) {
            let c = of[self.rng.below(of.len())];
            if !claims.contains(&c) {
                claims.push(c);
            }
        }
        let k = self.conflicts.len();
        Conflict {
            id: ConflictId::from_uuid(uid(6, k)),
            claims,
            status,
            owner: None,
            summary: format!("conflict {k}"),
            resolution: None,
            opened_at: ts(),
        }
    }

    async fn put_conflict(&mut self, c: Conflict, lbl: bool, scoped: bool) {
        let mut rec = Record::new(c.clone()).with_labels(labels(if lbl { &["x"] } else { &[] }));
        if scoped {
            rec = rec.with_scope(self.scope);
        }
        self.t.put(rec).await;
        match self.conflicts.iter().position(|o| o.id == c.id) {
            Some(i) => self.conflicts[i] = c,
            None => self.conflicts.push(c),
        }
    }

    fn keys(&self) -> Vec<PackKey> {
        let mut keys = Vec::new();
        for profile in [&[][..], &["x"][..]] {
            for target in [
                PackTarget::Node(self.subjects[0]),
                PackTarget::Node(self.subjects[1]),
                PackTarget::Tenant,
                PackTarget::Type(TypeName::new("Doc")),
            ] {
                keys.push(self.t.key(self.scope, target, profile));
            }
        }
        keys
    }
}

/// `subjects` Doc nodes with `per` claims each (predicates all different, every fourth claim
/// labelled `x`, beliefs from the seed), and stored conflicts over them: open, in review,
/// resolved and dismissed, some labelled, some without a scope, several naming one claim.
async fn world(seed: u64, subjects: usize, per: usize, per_claim: bool) -> W {
    let (t, store) = tenant(per_claim, TenantId::from_uuid(uid(1, seed as usize))).await;
    let scope = t.tenant_scope();
    let mut w = W {
        t,
        store,
        scope,
        subjects: Vec::new(),
        claims: Vec::new(),
        conflicts: Vec::new(),
        rng: Rng(seed),
    };
    for s in 0..subjects {
        let id = NodeId::from_uuid(uid(4, s));
        let mut tx = w.t.graph.tx(&w.t.sys(), &BranchName::main()).await.unwrap();
        tx.put_node(Node {
            id,
            ty: TypeName::new("Doc"),
            props: [("name".to_owned(), serde_json::json!(format!("Doc {s}")))].into(),
            labels: LabelSet::empty(),
            scopes: [scope].into(),
        })
        .unwrap();
        tx.commit_at(Cause::Human, "node", Vec::new(), ts())
            .await
            .unwrap();
        w.subjects.push(id);
    }
    for s in 0..subjects {
        for k in 0..per {
            let p = 0.3 + (w.rng.below(65) as f64) / 100.0;
            w.claim_tx(s, format!("p{k}"), p, k % 4 == 3).await;
        }
    }
    let statuses = [
        ConflictStatus::Open,
        ConflictStatus::InReview,
        ConflictStatus::Resolved,
        ConflictStatus::Dismissed,
    ];
    for _ in 0..(subjects * 4) {
        let s = w.rng.below(subjects);
        let n = 2 + w.rng.below(2);
        let status = statuses[w.rng.below(4)].clone();
        let c = w.conflict_over(s, n, status);
        let (lbl, scoped) = (w.rng.below(4) == 0, w.rng.below(4) != 0);
        w.put_conflict(c, lbl, scoped).await;
    }
    w
}

/// One change to the tenant, drawn from the world's generator.
async fn mutate(w: &mut W) {
    let subjects = w.subjects.len();
    match w.rng.below(4) {
        0 => {
            let s = w.rng.below(subjects);
            let c = w.conflict_over(s, 2, ConflictStatus::Open);
            w.put_conflict(c, false, true).await;
        }
        1 => {
            let i = w.rng.below(w.conflicts.len());
            let mut c = w.conflicts[i].clone();
            c.status = ConflictStatus::Resolved;
            w.put_conflict(c, false, true).await;
        }
        2 => {
            let s = w.rng.below(subjects);
            let n = w.claims.len();
            let p = 0.4 + (w.rng.below(55) as f64) / 100.0;
            w.claim_tx(s, format!("q{n}"), p, false).await;
        }
        _ => {
            let i = w.rng.below(w.conflicts.len());
            let mut c = w.conflicts[i].clone();
            c.status = ConflictStatus::InReview;
            w.put_conflict(c, false, true).await;
        }
    }
}

/// What every key's pack says now.
async fn packs_now(w: &W) -> Vec<Option<(Vec<ClaimId>, Vec<ConflictId>)>> {
    let mut out = Vec::new();
    for key in w.keys() {
        let pack =
            w.t.builder
                .build(&w.t.sys(), &key, ts())
                .await
                .unwrap()
                .map(|p| (p.citations, p.open_conflicts));
        out.push(pack);
    }
    out
}

#[tokio::test]
async fn the_new_path_builds_the_packs_the_per_claim_path_builds() {
    for seed in 0..6u64 {
        let mut old = world(seed, 4, 14, true).await;
        let mut new = world(seed, 4, 14, false).await;
        let (a, b) = (packs_now(&old).await, packs_now(&new).await);
        assert_eq!(a, b, "seed {seed}, first build");
        assert!(
            a.iter().flatten().any(|(_, c)| !c.is_empty()),
            "some pack lists open conflicts (seed {seed})"
        );
        for step in 0..8 {
            mutate(&mut old).await;
            mutate(&mut new).await;
            let (a, b) = (packs_now(&old).await, packs_now(&new).await);
            assert_eq!(a, b, "seed {seed}, step {step}");
        }
        let prompts = |w: &W| {
            w.t.model
                .requests()
                .iter()
                .map(|r| serde_json::to_string(r).unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(prompts(&old), prompts(&new), "seed {seed}: model prompts");
    }
}

/// Building the packs of one subject with 50 claims reads the open conflicts, not the conflicts
/// of each claim.
#[tokio::test]
async fn the_reads_for_a_subject_do_not_grow_with_its_claims() {
    let mut rows = Vec::new();
    for per in [10usize, 50, 100] {
        for per_claim in [true, false] {
            let w = world(9, 2, per, per_claim).await;
            let key = w.t.key(w.scope, PackTarget::Node(w.subjects[0]), &[]);
            w.store.take();
            w.t.builder
                .build(&w.t.sys(), &key, ts())
                .await
                .unwrap()
                .unwrap();
            let (claims, status) = conflicts_of_reads(&w.store.take());
            rows.push((per, per_claim, claims, status));
            if !per_claim {
                assert_eq!(claims, 0, "{per} claims");
                assert_eq!(status, 2, "{per} claims");
            } else {
                // Every fourth claim is labelled `x`, outside the empty profile: not a candidate.
                assert!(
                    claims >= per / 2,
                    "the old path reads once per candidate claim"
                );
            }
        }
    }
    eprintln!("(claims, old path, per-claim reads, status reads): {rows:?}");
}

/// Several packs of one job (one builder): the open conflicts are read once.
#[tokio::test]
async fn the_set_is_carried_from_one_pack_to_the_next() {
    let w = world(11, 4, 14, false).await;
    w.store.take();
    let keys = w.keys();
    for key in &keys {
        w.t.builder.build(&w.t.sys(), key, ts()).await.unwrap();
    }
    let (claims, status) = conflicts_of_reads(&w.store.take());
    assert_eq!(
        (claims, status),
        (0, 2),
        "{} packs, one read of the set",
        keys.len()
    );
    // The same builder again, at a moved head: brought up to date from the log, not read again.
    let mut w = w;
    mutate(&mut w).await;
    w.store.take();
    for key in &keys {
        w.t.builder.build(&w.t.sys(), key, ts()).await.unwrap();
    }
    let (claims, status) = conflicts_of_reads(&w.store.take());
    assert_eq!((claims, status), (0, 0));
}

/// A conflict created or resolved by a commit between two packs of one job is seen by the second.
#[tokio::test]
async fn a_commit_between_two_packs_is_seen_by_the_second() {
    let mut w = world(12, 3, 14, false).await;
    let first = w.t.key(w.scope, PackTarget::Node(w.subjects[0]), &[]);
    let second = w.t.key(w.scope, PackTarget::Node(w.subjects[1]), &[]);
    let sys = w.t.sys();
    let before =
        w.t.builder
            .build(&sys, &first, ts())
            .await
            .unwrap()
            .unwrap();

    // A new open conflict over claims of the second subject, scope and labels visible.
    let c = w.conflict_over(1, 3, ConflictStatus::Open);
    let cid = c.id;
    w.put_conflict(c, false, true).await;
    let pack =
        w.t.builder
            .build(&sys, &second, ts())
            .await
            .unwrap()
            .unwrap();
    let _ = before;
    // The conflict is listed when it names a claim the pack cites (all 14 claims fit).
    assert!(pack.open_conflicts.contains(&cid), "{pack:?}");

    // Resolved by the next commit: the third pack (another profile of the same subject) and the
    // second pack again no longer list it.
    let mut c = w.conflicts.last().cloned().unwrap();
    c.status = ConflictStatus::Resolved;
    w.put_conflict(c, false, true).await;
    let again =
        w.t.builder
            .build(&sys, &second, ts())
            .await
            .unwrap()
            .unwrap();
    assert!(!again.open_conflicts.contains(&cid), "{again:?}");
    let other = w.t.key(w.scope, PackTarget::Node(w.subjects[1]), &["x"]);
    let other =
        w.t.builder
            .build(&sys, &other, ts())
            .await
            .unwrap()
            .unwrap();
    assert!(!other.open_conflicts.contains(&cid), "{other:?}");
}

/// A head the log cannot connect to (more than 64 commits on, or a commit that changed more
/// than 256 nodes) forces a fresh read, and the answer still holds what changed.
#[tokio::test]
async fn a_head_the_log_cannot_connect_to_forces_a_fresh_read() {
    let mut w = world(13, 2, 14, false).await;
    let key = w.t.key(w.scope, PackTarget::Node(w.subjects[0]), &[]);
    let sys = w.t.sys();
    w.t.builder.build(&sys, &key, ts()).await.unwrap().unwrap();

    // Within reach of the log: no fresh read.
    w.t.node("Doc", "filler", &[w.scope]).await;
    w.store.take();
    w.t.builder.build(&sys, &key, ts()).await.unwrap();
    assert_eq!(conflicts_of_reads(&w.store.take()), (0, 0));

    // More than 64 commits on, the last of them a conflict over this subject's claims.
    for i in 0..70 {
        w.t.node("Doc", &format!("filler {i}"), &[w.scope]).await;
    }
    let c = w.conflict_over(0, 3, ConflictStatus::Open);
    let cid = c.id;
    w.put_conflict(c, false, true).await;
    w.store.take();
    let pack = w.t.builder.build(&sys, &key, ts()).await.unwrap().unwrap();
    assert_eq!(conflicts_of_reads(&w.store.take()), (0, 2), "read again");
    assert!(pack.open_conflicts.contains(&cid));

    // One commit that changes more than 256 nodes.
    let mut tx = w.t.graph.tx(&sys, &BranchName::main()).await.unwrap();
    for i in 0..300 {
        tx.put_node(Node {
            id: NodeId::from_uuid(uid(8, i)),
            ty: TypeName::new("Doc"),
            props: Default::default(),
            labels: LabelSet::empty(),
            scopes: [w.scope].into(),
        })
        .unwrap();
    }
    tx.commit_at(Cause::Human, "bulk", Vec::new(), ts())
        .await
        .unwrap();
    let mut c = w.conflicts.last().cloned().unwrap();
    c.status = ConflictStatus::Dismissed;
    w.put_conflict(c, false, true).await;
    w.store.take();
    let pack = w.t.builder.build(&sys, &key, ts()).await.unwrap().unwrap();
    assert_eq!(conflicts_of_reads(&w.store.take()), (0, 2), "read again");
    assert!(!pack.open_conflicts.contains(&cid));
}

/// The kept set is per tenant, is never used for another, and is gone after `forget_tenant`.
#[tokio::test]
async fn the_set_is_per_tenant_and_can_be_forgotten() {
    let a = world(21, 2, 14, false).await;
    let b_tenant = TenantId::from_uuid(uid(1, 22));
    // A second tenant in the same graph, built by the same builder.
    let admin_b = Person {
        id: PersonId::from_uuid(uid(2, 1)),
        display_name: "Bo".into(),
        email: None,
        manager: None,
        locale: None,
    };
    let boot_b =
        a.t.graph
            .bootstrap(
                &ctx_for(b_tenant, Actor::Person(admin_b.id)),
                admin_b.clone(),
            )
            .await
            .unwrap();
    let sys_b = ctx_for(b_tenant, Actor::System);
    let sys_a = a.t.sys();

    // Tenant B: one subject, 14 claims, one open conflict over three of them.
    let target = NodeId::from_uuid(uid(4, 900));
    let mut tx = a.t.graph.tx(&sys_b, &BranchName::main()).await.unwrap();
    tx.put_node(Node {
        id: target,
        ty: TypeName::new("Doc"),
        props: Default::default(),
        labels: LabelSet::empty(),
        scopes: [boot_b.tenant_scope].into(),
    })
    .unwrap();
    let src = tx
        .add_source(Record::new(Source {
            id: SourceId::from_uuid(uid(3, 900)),
            kind: SourceKind::Other("test".into()),
            uri: None,
            content: SourceContent::Inline {
                text: "x".into(),
                language: "en".into(),
            },
            author: None,
            captured_at: ts(),
        }))
        .unwrap();
    let mut ids = Vec::new();
    for k in 0..14 {
        let id = ClaimId::from_uuid(uid(5, 900 + k));
        tx.assert_claim(
            Claim {
                id,
                subject: target,
                predicate: format!("b{k}"),
                object: ClaimObject::Value(serde_json::json!(k)),
                statement: format!("b statement {k}"),
                kind: ClaimKind::Fact,
                status: ClaimStatus::Active,
                belief: LogOdds::from_probability(0.8),
                confidential: false,
                asserted_at: ts(),
            },
            &[src],
            None,
            &[boot_b.tenant_scope],
        )
        .unwrap();
        ids.push(id);
    }
    let b_conflict = ConflictId::from_uuid(uid(6, 900));
    tx.put(
        Record::new(Conflict {
            id: b_conflict,
            claims: ids[..3].to_vec(),
            status: ConflictStatus::Open,
            owner: None,
            summary: "b".into(),
            resolution: None,
            opened_at: ts(),
        })
        .with_scope(boot_b.tenant_scope),
    )
    .unwrap();
    tx.commit_at(Cause::Human, "b", Vec::new(), ts())
        .await
        .unwrap();

    let key_a = a.t.key(a.scope, PackTarget::Node(a.subjects[0]), &[]);
    let key_b = PackKey {
        scope: boot_b.tenant_scope,
        target: PackTarget::Node(target),
        profile: LabelSet::empty(),
    };
    let pa =
        a.t.builder
            .build(&sys_a, &key_a, ts())
            .await
            .unwrap()
            .unwrap();
    let pb =
        a.t.builder
            .build(&sys_b, &key_b, ts())
            .await
            .unwrap()
            .unwrap();
    assert_eq!(pb.open_conflicts, vec![b_conflict]);
    assert!(!pa.open_conflicts.contains(&b_conflict));
    assert!(
        pa.open_conflicts
            .iter()
            .all(|c| a.conflicts.iter().any(|k| k.id == *c))
    );

    // Both tenants are kept: building again at the same head reads nothing.
    a.store.take();
    a.t.builder.build(&sys_a, &key_a, ts()).await.unwrap();
    a.t.builder.build(&sys_b, &key_b, ts()).await.unwrap();
    assert_eq!(conflicts_of_reads(&a.store.take()), (0, 0));

    // Forgetting one tenant drops its set only.
    a.t.builder.forget_tenant(b_tenant);
    a.store.take();
    a.t.builder.build(&sys_a, &key_a, ts()).await.unwrap();
    assert_eq!(conflicts_of_reads(&a.store.take()), (0, 0));
    // B is read again at its (unchanged) head, and the pack is the same.
    let again =
        a.t.builder
            .build(&sys_b, &key_b, ts())
            .await
            .unwrap()
            .unwrap();
    assert_eq!(conflicts_of_reads(&a.store.take()), (0, 2));
    assert_eq!(again.open_conflicts, vec![b_conflict]);
}

/// The first read of the open set costs what the open conflicts cost; above `MAX_OPEN_CONFLICTS`
/// (5,000) a tenant stays on per-claim reads. Numbers for 1,000 and 10,000 open conflicts.
#[tokio::test]
async fn the_cost_of_the_first_read_at_1000_and_10000_open_conflicts() {
    for open in [1_000usize, 10_000] {
        let mut w = world(31, 2, 50, false).await;
        // Open conflicts over claims of subject 1 (the pack is for subject 0), spread over many.
        let mut tx = w.t.graph.tx(&w.t.sys(), &BranchName::main()).await.unwrap();
        let of: Vec<ClaimId> = w
            .claims
            .iter()
            .filter(|(_, s)| *s == 1)
            .map(|(c, _)| *c)
            .collect();
        for i in 0..open {
            tx.put(
                Record::new(Conflict {
                    id: ConflictId::from_uuid(uid(6, 1_000 + i)),
                    claims: vec![of[i % of.len()], of[(i * 7 + 1) % of.len()]],
                    status: ConflictStatus::Open,
                    owner: None,
                    summary: format!("c{i}"),
                    resolution: None,
                    opened_at: ts(),
                })
                .with_scope(w.scope),
            )
            .unwrap();
        }
        tx.commit_at(Cause::Human, "many", Vec::new(), ts())
            .await
            .unwrap();
        w.conflicts.clear();
        let key = w.t.key(w.scope, PackTarget::Node(w.subjects[1]), &[]);
        w.store.take();
        let started = std::time::Instant::now();
        let first =
            w.t.builder
                .build(&w.t.sys(), &key, ts())
                .await
                .unwrap()
                .unwrap();
        let first_time = started.elapsed();
        let first_calls = w.store.take();
        let (claims, status) = conflicts_of_reads(&first_calls);

        // The same pack by the per-claim path, for the time.
        let old = world(31, 2, 50, true).await;
        let mut tx = old
            .t
            .graph
            .tx(&old.t.sys(), &BranchName::main())
            .await
            .unwrap();
        for i in 0..open {
            tx.put(
                Record::new(Conflict {
                    id: ConflictId::from_uuid(uid(6, 1_000 + i)),
                    claims: vec![of[i % of.len()], of[(i * 7 + 1) % of.len()]],
                    status: ConflictStatus::Open,
                    owner: None,
                    summary: format!("c{i}"),
                    resolution: None,
                    opened_at: ts(),
                })
                .with_scope(old.scope),
            )
            .unwrap();
        }
        tx.commit_at(Cause::Human, "many", Vec::new(), ts())
            .await
            .unwrap();
        let old_key = old.t.key(old.scope, PackTarget::Node(old.subjects[1]), &[]);
        old.store.take();
        let started = std::time::Instant::now();
        let slow = old
            .t
            .builder
            .build(&old.t.sys(), &old_key, ts())
            .await
            .unwrap()
            .unwrap();
        let old_time = started.elapsed();
        let (old_claims, _) = conflicts_of_reads(&old.store.take());
        assert_eq!(first.citations, slow.citations);
        assert_eq!(first.open_conflicts.len(), slow.open_conflicts.len());
        eprintln!(
            "{open} open conflicts: new path {claims} per-claim + {status} status reads, \
             {first_time:?}; old path {old_claims} per-claim reads, {old_time:?} \
             (debug build, in-memory store)"
        );
        if open <= 5_000 {
            assert_eq!((claims, status), (0, 2));
        } else {
            // Above the cap the tenant is read per claim: the first status read found out (the
            // second is skipped), then one read per claim; and it stays so (no status read).
            assert_eq!(status, 1);
            assert!(claims >= 30, "{claims}");
            w.store.take();
            w.t.builder.build(&w.t.sys(), &key, ts()).await.unwrap();
            let (_, again) = conflicts_of_reads(&w.store.take());
            assert_eq!(again, 0);
        }
    }
}

// ---- spec 0165: the set is a handle that builders share -------------------------------------

/// A second builder over the world's graph, as a job makes one each time.
fn builder_of(w: &W) -> PackBuilder {
    PackBuilder::new(w.t.graph.clone(), w.t.model.clone(), PackConfig::default())
}

async fn build_all(w: &W, b: &PackBuilder) -> Vec<Option<ko_kernel::Pack>> {
    let mut out = Vec::new();
    for key in w.keys() {
        out.push(b.build(&w.t.sys(), &key, ts()).await.unwrap());
    }
    out
}

fn shape(packs: &[Option<ko_kernel::Pack>]) -> Vec<(Vec<ClaimId>, Vec<ConflictId>, String)> {
    packs
        .iter()
        .flatten()
        .map(|p| {
            (
                p.citations.clone(),
                p.open_conflicts.clone(),
                p.summary.clone(),
            )
        })
        .collect()
}

#[tokio::test]
async fn builders_given_one_handle_share_the_set_and_one_without_starts_cold() {
    let mut w = world(21, 4, 14, false).await;
    let kept = ko_packs::PackKept::new();
    let (b1, b2) = (
        builder_of(&w).with_kept(kept.clone()),
        builder_of(&w).with_kept(kept.clone()),
    );
    w.store.take();
    build_all(&w, &b1).await;
    assert_eq!(
        conflicts_of_reads(&w.store.take()),
        (0, 2),
        "the first job reads the set"
    );
    assert_eq!(kept.tenants(), 1);
    assert!(kept.open_conflicts(w.t.tenant).is_some());

    // The next job's builder: new object, same handle, the head moved: nothing read by status.
    mutate(&mut w).await;
    w.store.take();
    let shared = build_all(&w, &b2).await;
    assert_eq!(conflicts_of_reads(&w.store.take()), (0, 0));
    // A builder without a handle is cold, and builds the same packs.
    let alone = build_all(&w, &builder_of(&w)).await;
    assert_eq!(conflicts_of_reads(&w.store.take()).1, 2);
    assert_eq!(shape(&shared), shape(&alone));
    // And the same as the path that reads per claim.
    let per_claim = build_all(&w, &builder_of(&w).with_per_claim_conflict_reads()).await;
    assert_eq!(shape(&shared), shape(&per_claim));
}

#[tokio::test]
async fn a_scope_gives_builders_made_without_a_handle_the_scopes_set() {
    let w = world(22, 4, 14, false).await;
    let kept = ko_packs::PackKept::new();
    w.store.take();
    kept.scope(async { build_all(&w, &builder_of(&w)).await })
        .await;
    assert_eq!(conflicts_of_reads(&w.store.take()), (0, 2));
    kept.scope(async { build_all(&w, &builder_of(&w)).await })
        .await;
    assert_eq!(
        conflicts_of_reads(&w.store.take()),
        (0, 0),
        "another builder, the same scope"
    );
    build_all(&w, &builder_of(&w)).await;
    assert_eq!(
        conflicts_of_reads(&w.store.take()).1,
        2,
        "outside a scope: cold"
    );
}

#[tokio::test]
async fn forgetting_drops_the_set_and_the_cap_drops_the_least_recently_used_tenant() {
    let a = world(23, 4, 14, false).await;
    let kept = ko_packs::PackKept::with_max_tenants(1);
    assert_eq!(kept.max_tenants(), 1);
    let ba = builder_of(&a).with_kept(kept.clone());
    build_all(&a, &ba).await;
    ba.forget_tenant(a.t.tenant);
    assert!(kept.open_conflicts(a.t.tenant).is_none());
    assert_eq!(kept.tenants(), 0);

    // Two tenants (two graphs), one place: the one that read last keeps it.
    let b = world(24, 4, 14, false).await;
    let bb = builder_of(&b).with_kept(kept.clone());
    build_all(&a, &ba).await;
    build_all(&b, &bb).await;
    assert_eq!(kept.tenants(), 1);
    assert!(kept.open_conflicts(a.t.tenant).is_none());
    assert!(kept.open_conflicts(b.t.tenant).is_some());
    // The evicted tenant reads again and gets the packs the per-claim path gives.
    a.store.take();
    let again = build_all(&a, &ba).await;
    assert_eq!(conflicts_of_reads(&a.store.take()).1, 2);
    let reference = build_all(&a, &builder_of(&a).with_per_claim_conflict_reads()).await;
    assert_eq!(shape(&again), shape(&reference));
}

#[allow(dead_code)]
async fn _head(store: &dyn Store, t: &T) -> CommitId {
    store.resolve(&t.sys(), &Ref::main()).await.unwrap()
}
