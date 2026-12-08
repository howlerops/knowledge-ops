//! Spec 0161: the claims about a linked subject are not read again for every group.
//!
//! * The engine keeps, between runs, the ids of the claims of the subjects it has read, advanced
//!   from the log. It finds exactly what the path that reads every subject in every run
//!   (`with_per_subject_claim_reads`) finds: same conflicts, edges, questions and model requests,
//!   on generated tenants (fixed seeds) with shared and linked subjects, statements naming another
//!   subject, and claims retracted, superseded and moved to another subject between runs.
//! * A warm run reads `Claim` by `subject` once per subject of its new claims, not per linked
//!   subject.
//! * A claim added, retracted or superseded between two runs is seen; a head the log cannot
//!   connect forces a fresh read; `forget_tenant` drops the memory.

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
use ko_store::{Ref, get_record, records_of};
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

fn claim(
    id: ClaimId,
    subject: NodeId,
    statement: String,
    at: DateTime<Utc>,
    kind: ClaimKind,
) -> Claim {
    Claim {
        id,
        subject,
        predicate: "size".into(),
        object: ClaimObject::Value(json!(statement)),
        statement,
        kind,
        status: ClaimStatus::Active,
        belief: LogOdds::ZERO,
        confidential: false,
        asserted_at: at,
    }
}

struct World {
    engine: ConflictEngine,
    store: Arc<Logging>,
    graph: Graph,
    sys: TenantCtx,
    admin: TenantCtx,
    tenant: TenantId,
    subjects: Vec<NodeId>,
    /// Every stored claim, with its gadget number.
    stored: Vec<ClaimId>,
    src: SourceId,
    model: Arc<MockChat>,
    rng: Rng,
    next_claim: usize,
    per_subject: bool,
}

/// `subjects` gadgets with 3 to 5 claims each (some perceptions), each linked to `links` others.
async fn build(seed: u64, subjects: usize, links: usize, per_subject: bool) -> World {
    let store = Arc::new(Logging::default());
    let graph = Graph::new(
        store.clone(),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    );
    let tenant = TenantId::from_uuid(uid(1, seed as usize));
    let person = Person {
        id: PersonId::from_uuid(uid(2, 0)),
        display_name: "Ada".into(),
        email: None,
        manager: None,
        locale: None,
    };
    let admin = TenantCtx::new(tenant, Region::new("us-east"), Actor::Person(person.id));
    graph.bootstrap(&admin, person).await.unwrap();
    let sys = TenantCtx::new(tenant, Region::new("us-east"), Actor::System);

    let mut rng = Rng(seed);
    let earlier = ts() - chrono::Duration::days(1);
    let mut tx = graph.tx(&admin, &BranchName::main()).await.unwrap();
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
    let mut ids = Vec::new();
    let mut stored = Vec::new();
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
        for _ in 0..3 + rng.below(3) {
            let id = ClaimId::from_uuid(uid(5, stored.len()));
            let size = rng.below(4);
            // Some statements name another gadget (the "statements naming the subject" source).
            let named = if rng.below(4) == 0 {
                rng.below(subjects)
            } else {
                s
            };
            let kind = if rng.below(7) == 0 {
                ClaimKind::Perception
            } else {
                ClaimKind::Fact
            };
            tx.assert_claim(
                claim(
                    id,
                    subject,
                    format!("gadget {named} has size {size}"),
                    earlier,
                    kind,
                ),
                &[src],
                None,
                &[],
            )
            .unwrap();
            stored.push(id);
        }
        ids.push(subject);
    }
    for s in 0..subjects {
        for _ in 0..links {
            let t = rng.below(subjects);
            if t != s {
                tx.link("related_to", ids[s], ids[t]);
            }
        }
    }
    tx.commit_at(Cause::Human, "seed", vec![src], ts())
        .await
        .unwrap();

    let model = Arc::new(model());
    let mut engine = ConflictEngine::new(graph.clone(), model.clone(), DetectConfig::default());
    if per_subject {
        engine = engine.with_per_subject_claim_reads();
    }
    World {
        engine,
        store,
        graph,
        sys,
        admin,
        tenant,
        subjects: ids,
        stored,
        src,
        model,
        rng,
        next_claim: 0,
        per_subject,
    }
}

impl World {
    /// `n` new claims, each about a gadget picked by the generator, in one commit.
    async fn add_claims(&mut self, n: usize) -> Vec<ClaimId> {
        let mut tx = self
            .graph
            .tx(&self.admin, &BranchName::main())
            .await
            .unwrap();
        let mut out = Vec::new();
        for _ in 0..n {
            let s = self.rng.below(self.subjects.len());
            let id = ClaimId::from_uuid(uid(7, self.next_claim));
            self.next_claim += 1;
            let named = if self.rng.below(5) == 0 {
                self.rng.below(self.subjects.len())
            } else {
                s
            };
            tx.assert_claim(
                claim(
                    id,
                    self.subjects[s],
                    format!("gadget {named} has size {}", 4 + self.rng.below(3)),
                    ts(),
                    ClaimKind::Fact,
                ),
                &[self.src],
                None,
                &[],
            )
            .unwrap();
            out.push(id);
        }
        tx.commit_at(Cause::Human, "new claims", vec![self.src], ts())
            .await
            .unwrap();
        out
    }

    async fn edit(&self, id: ClaimId, f: impl FnOnce(&mut Claim)) {
        let mut rec = get_record::<Claim>(
            &*self.graph.system_store(&self.sys).unwrap(),
            &self.sys,
            &Ref::main(),
            id.into(),
        )
        .await
        .unwrap()
        .unwrap();
        f(&mut rec.value);
        let mut tx = self.graph.tx(&self.sys, &BranchName::main()).await.unwrap();
        tx.put(rec).unwrap();
        tx.commit_at(Cause::Human, "edit", vec![], ts())
            .await
            .unwrap();
    }

    /// Retracts, supersedes or moves a few stored claims (one commit each).
    async fn mutate(&mut self) {
        for _ in 0..3 {
            let id = self.stored[self.rng.below(self.stored.len())];
            let to = self.subjects[self.rng.below(self.subjects.len())];
            match self.rng.below(3) {
                0 => self.edit(id, |c| c.status = ClaimStatus::Retracted).await,
                1 => self.edit(id, |c| c.status = ClaimStatus::Superseded).await,
                _ => self.edit(id, |c| c.subject = to).await,
            }
        }
    }

    async fn sweep(&self) -> ko_conflict::Sweep {
        self.engine
            .sweep(&self.sys, &BranchName::main(), ts())
            .await
            .unwrap()
    }

    async fn detect(&self, new: &[ClaimId]) -> ko_conflict::Detection {
        self.engine
            .detect(&self.sys, &BranchName::main(), new, ts())
            .await
            .unwrap()
    }

    fn requests(&self) -> Vec<String> {
        self.model
            .requests()
            .iter()
            .map(|r| r.messages[0].content.clone())
            .collect()
    }

    /// What a tenant holds, without the random ids of what a run made: conflicts as (status,
    /// claims) and the contradicts / supports edges between claims.
    async fn signature(
        &self,
    ) -> (
        Vec<(String, BTreeSet<Uuid>)>,
        BTreeSet<(Uuid, Uuid, String)>,
    ) {
        let store = self.graph.system_store(&self.sys).unwrap();
        let mut conflicts: Vec<(String, BTreeSet<Uuid>)> =
            records_of::<Conflict>(&*store, &self.sys, &Ref::main())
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
        for c in records_of::<Claim>(&*store, &self.sys, &Ref::main())
            .await
            .unwrap()
        {
            for ty in [CONTRADICTS, SUPPORTS] {
                for e in store
                    .edges_from(&self.sys, &Ref::main(), c.value.id.into(), Some(ty))
                    .await
                    .unwrap()
                {
                    edges.insert((c.value.id.as_uuid(), e.to.as_uuid(), ty.to_owned()));
                }
            }
        }
        (conflicts, edges)
    }
}

fn subject_reads(calls: &[String]) -> usize {
    calls
        .iter()
        .filter(|c| c.as_str() == "nodes_by_prop Claim subject")
        .count()
}

#[tokio::test]
async fn the_kept_ids_find_what_reading_every_subject_finds() {
    let mut total_old = 0;
    let mut total_new = 0;
    for seed in 0..8u64 {
        let mut old = build(seed, 16, 6, true).await;
        let mut new = build(seed, 16, 6, false).await;
        for round in 0..4 {
            // The same generator state in both worlds: the same claims and edits.
            let (n_old, n_new) = (old.add_claims(9).await, new.add_claims(9).await);
            assert_eq!(n_old, n_new);
            if round > 0 {
                old.mutate().await;
                new.mutate().await;
            }
            old.store.take();
            new.store.take();
            let d_old = old.detect(&n_old).await;
            let d_new = new.detect(&n_new).await;
            total_old += subject_reads(&old.store.take());
            total_new += subject_reads(&new.store.take());
            assert_eq!(
                d_old.conflicts.len(),
                d_new.conflicts.len(),
                "{seed}/{round}"
            );
            assert_eq!(
                d_old.questions.len(),
                d_new.questions.len(),
                "{seed}/{round}"
            );
            assert_eq!(d_old.supports.len(), d_new.supports.len(), "{seed}/{round}");
            assert_eq!(d_old.commit.is_some(), d_new.commit.is_some());
            assert_eq!(
                old.signature().await,
                new.signature().await,
                "after detect, seed {seed} round {round}"
            );
            assert_eq!(old.requests(), new.requests(), "seed {seed} round {round}");
        }
        let (s_old, s_new) = (old.sweep().await, new.sweep().await);
        assert_eq!(s_old.checks, s_new.checks, "seed {seed}");
        assert_eq!(s_old.joined.len(), s_new.joined.len(), "seed {seed}");
        assert_eq!(old.signature().await, new.signature().await, "sweep {seed}");
        assert_eq!(old.requests(), new.requests(), "sweep, seed {seed}");
        // Something happened.
        assert!(!new.signature().await.0.is_empty(), "seed {seed}");
    }
    eprintln!(
        "Claim by subject reads over 8 seeds x 4 runs: before {total_old}, after {total_new}"
    );
    assert!(total_new < total_old);
}

/// The shape of the load seed: many subjects, each linked to many others, a group of 14 new
/// claims. Reports and asserts the reads of the group.
#[tokio::test]
async fn a_warm_group_reads_by_subject_once_per_new_claim() {
    let mut numbers = Vec::new();
    for per_subject in [true, false] {
        let mut w = build(11, 60, 40, per_subject).await;
        // Ten groups warm the memory (the first costs what the old path always costs).
        let (cold, _) = w.warm_up().await;
        let second = w.add_claims(14).await;
        let distinct: BTreeSet<NodeId> = {
            let mut s = BTreeSet::new();
            for id in &second {
                let rec = w.claim_subject(*id).await;
                s.insert(rec);
            }
            s
        };
        w.store.take();
        w.detect(&second).await;
        let warm = subject_reads(&w.store.take());
        eprintln!(
            "{per_subject} cold {cold} warm {warm} distinct {}",
            distinct.len()
        );
        numbers.push((per_subject, cold, warm, distinct.len()));
        if per_subject {
            // The old path reads every linked subject of every new claim.
            assert!(warm > 14 * 5, "old path: {warm}");
        } else {
            assert!(
                warm <= second.len(),
                "a warm group of {} reads {warm}",
                second.len()
            );
            assert!(warm <= distinct.len());
        }
    }
    eprintln!(
        "(old path?, cold group reads, warm group reads, distinct new subjects): {numbers:?}"
    );
}

impl World {
    /// Runs groups of 14 new claims until every region of the tenant was read once, and returns
    /// the reads of the first group (everything is unknown then) and of the last.
    async fn warm_up(&mut self) -> (usize, usize) {
        let mut first = 0;
        let mut last = 0;
        for i in 0..10 {
            let group = self.add_claims(14).await;
            self.store.take();
            self.detect(&group).await;
            last = subject_reads(&self.store.take());
            if i == 0 {
                first = last;
            }
        }
        (first, last)
    }

    async fn claim_subject(&self, id: ClaimId) -> NodeId {
        get_record::<Claim>(
            &*self.graph.system_store(&self.sys).unwrap(),
            &self.sys,
            &Ref::main(),
            id.into(),
        )
        .await
        .unwrap()
        .unwrap()
        .value
        .subject
    }
}

/// What happens between two runs: a new claim, and on gadget 2 one claim retracted, one superseded
/// and one added; then the run for the new claim. Returns the model requests of that run.
async fn between_two_runs(w: &mut World) -> Vec<String> {
    w.warm_up().await;
    let target = w.subjects[1];
    let two = w.subjects[2];
    let added = w.add_claims(1).await[0];
    w.edit(added, |c| {
        c.subject = target;
        c.statement = "gadget 2 has size 99".into();
    })
    .await;
    let mut on_two = Vec::new();
    for id in w.stored.clone() {
        if w.claim_subject(id).await == two {
            on_two.push(id);
        }
    }
    w.edit(on_two[0], |c| c.status = ClaimStatus::Retracted)
        .await;
    w.edit(on_two[1], |c| c.status = ClaimStatus::Superseded)
        .await;
    let fresh = w.add_claims(1).await[0];
    w.edit(fresh, |c| {
        c.subject = two;
        c.statement = "gadget 2 has size 7".into();
    })
    .await;
    let before = w.requests().len();
    w.store.take();
    w.detect(&[added]).await;
    // Seen through the log, not read again: one read, for the new claim's own subject.
    let reads = subject_reads(&w.store.take());
    assert!(
        reads <= 1 || w.per_subject,
        "{reads} reads by subject in the second run"
    );
    w.requests().split_off(before)
}

/// A claim a commit between two runs added, retracted or superseded is seen by the second run:
/// the run's model request is the one the path that reads every subject makes.
#[tokio::test]
async fn a_claim_changed_between_two_runs_is_seen_by_the_second() {
    let mut w = build(4, 3, 2, false).await;
    let mut reference = build(4, 3, 2, true).await;
    let (mine, theirs) = (
        between_two_runs(&mut w).await,
        between_two_runs(&mut reference).await,
    );
    assert_eq!(mine, theirs);
    assert_eq!(mine.len(), 1);
    assert_eq!(w.signature().await, reference.signature().await);
}

/// A commit the log cannot walk (more than 256 changed nodes) forces a fresh read of the
/// subjects; the answer is the same.
#[tokio::test]
async fn a_head_the_log_cannot_connect_is_read_again() {
    let mut w = build(6, 12, 8, false).await;
    w.warm_up().await;

    // The next group, with the memory intact: reads bounded by the new claims.
    let next = w.add_claims(6).await;
    w.store.take();
    w.detect(&next).await;
    let warm = subject_reads(&w.store.take());
    assert!(warm <= 6, "{warm}");

    // 300 nodes changed in one commit: the log walk gives up.
    let mut tx = w.graph.tx(&w.sys, &BranchName::main()).await.unwrap();
    for i in 0..300 {
        tx.put_node(Node {
            id: NodeId::from_uuid(uid(9, i)),
            ty: TypeName::new("Doc"),
            props: Default::default(),
            labels: LabelSet::empty(),
            scopes: Default::default(),
        })
        .unwrap();
    }
    tx.commit_at(Cause::Human, "bulk", vec![], ts())
        .await
        .unwrap();
    let after = w.add_claims(6).await;
    w.store.take();
    w.detect(&after).await;
    let fresh = subject_reads(&w.store.take());
    assert!(fresh > 6, "the memory was not dropped: {fresh} reads");

    // And it is kept again from there: a few groups read the regions the run missed, then
    // the reads are bounded by the new claims again.
    let (_, last) = w.warm_up().await;
    assert!(last <= 14, "{last}");
}

#[tokio::test]
async fn forget_tenant_drops_the_memory() {
    let mut w = build(8, 12, 8, false).await;
    w.warm_up().await;
    let next = w.add_claims(6).await;
    w.store.take();
    w.detect(&next).await;
    let warm = subject_reads(&w.store.take());
    assert!(warm <= 6, "{warm}");

    // Another tenant's forget leaves this one alone.
    w.engine.forget_tenant(TenantId::from_uuid(uid(1, 999)));
    let more = w.add_claims(6).await;
    w.store.take();
    w.detect(&more).await;
    assert!(subject_reads(&w.store.take()) <= 6);

    w.engine.forget_tenant(w.tenant);
    let last = w.add_claims(6).await;
    w.store.take();
    w.detect(&last).await;
    let cold = subject_reads(&w.store.take());
    assert!(cold > 6, "forget_tenant kept the memory: {cold} reads");
}
