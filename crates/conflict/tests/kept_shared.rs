//! Spec 0165: the memories of conflict detection (claims by subject, open conflicts) live in a
//! handle that engines share, so they last as long as whoever owns the handle, not as long as one
//! engine.
//!
//! * Engines given one `ConflictKept` share the memory: the second engine's run is warm.
//! * An engine made without one keeps its own, and inside `ConflictKept::scope` uses the scope's.
//! * The open conflicts are carried too: a later sweep reads none by status.
//! * `forget_tenant` drops the memory (a run that holds it while it is forgotten is tested in
//!   `ko-worker`'s `kept_sets.rs`, where a gate parks the run).
//! * More tenants than the cap: the least recently used is dropped and read again, rightly.

#![allow(clippy::unwrap_used)]

mod common;
#[path = "common/logging.rs"]
mod logging;

use std::sync::Arc;

use common::{candidates_of, reply, ts};
use ko_conflict::{ConflictEngine, ConflictKept, DetectConfig};
use ko_graph::Graph;
use ko_kernel::*;
use ko_models::MockChat;
use ko_policy::{Authorizer, PolicySet};
use logging::Logging;
use serde_json::json;
use uuid::Uuid;

const LINKED: usize = 12;

fn uid(kind: u128, i: usize) -> Uuid {
    Uuid::from_u128((kind << 100) | (i as u128 + 1))
}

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

struct Tenant {
    sys: TenantCtx,
    admin: TenantCtx,
    hub: NodeId,
    src: SourceId,
    next: usize,
}

struct World {
    graph: Graph,
    store: Arc<Logging>,
    model: Arc<MockChat>,
}

fn world() -> World {
    let store = Arc::new(Logging::default());
    let graph = Graph::new(
        store.clone(),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    );
    World {
        graph,
        store,
        model: Arc::new(model()),
    }
}

fn claim(id: ClaimId, subject: NodeId, statement: String) -> Claim {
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
        asserted_at: ts(),
    }
}

impl World {
    fn engine(&self) -> ConflictEngine {
        ConflictEngine::new(
            self.graph.clone(),
            self.model.clone(),
            DetectConfig::default(),
        )
    }

    /// A tenant `n` with a hub linked to `LINKED` gadgets (a claim each), and one open conflict
    /// between two claims about the first gadget.
    async fn tenant(&self, n: usize) -> Tenant {
        let id = TenantId::from_uuid(uid(1, n));
        let person = Person {
            id: PersonId::from_uuid(uid(2, n)),
            display_name: "Ada".into(),
            email: None,
            manager: None,
            locale: None,
        };
        let admin = TenantCtx::new(id, Region::new("us-east"), Actor::Person(person.id));
        self.graph.bootstrap(&admin, person).await.unwrap();
        let sys = TenantCtx::new(id, Region::new("us-east"), Actor::System);
        let mut tx = self.graph.tx(&admin, &BranchName::main()).await.unwrap();
        let src = tx
            .add_source(Record::new(Source {
                id: SourceId::from_uuid(uid(3, n)),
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
        let node = |i: usize, title: String| Node {
            id: NodeId::from_uuid(uid(4, i)),
            ty: TypeName::new("Doc"),
            props: [("title".to_owned(), json!(title))].into_iter().collect(),
            labels: LabelSet::empty(),
            scopes: Default::default(),
        };
        let hub = node(0, "hub".into());
        let hub_id = hub.id;
        tx.put_node(hub).unwrap();
        let mut first = Vec::new();
        for i in 1..=LINKED {
            let n_i = node(i, format!("gadget {i}"));
            let subject = n_i.id;
            tx.put_node(n_i).unwrap();
            tx.link("related_to", hub_id, subject);
            let c = tx
                .assert_claim(
                    claim(
                        ClaimId::from_uuid(uid(5, i)),
                        subject,
                        format!("gadget {i} has size 1"),
                    ),
                    &[src],
                    None,
                    &[],
                )
                .unwrap();
            if i == 1 {
                first.push(c);
                let c2 = tx
                    .assert_claim(
                        claim(
                            ClaimId::from_uuid(uid(6, i)),
                            subject,
                            "gadget 1 has size 2".into(),
                        ),
                        &[src],
                        None,
                        &[],
                    )
                    .unwrap();
                first.push(c2);
            }
        }
        let mut rec = Record::new(Conflict {
            id: ConflictId::from_uuid(uid(7, n)),
            claims: first,
            status: ConflictStatus::Open,
            owner: None,
            summary: "gadget 1".into(),
            resolution: None,
            opened_at: ts(),
        });
        rec.scopes = Default::default();
        tx.put(rec).unwrap();
        tx.commit_at(Cause::Human, "seed", vec![src], ts())
            .await
            .unwrap();
        Tenant {
            sys,
            admin,
            hub: hub_id,
            src,
            next: 0,
        }
    }

    /// A new claim about the hub (nothing contradicts it), in its own commit.
    async fn add(&self, t: &mut Tenant) -> ClaimId {
        let id = ClaimId::from_uuid(uid(
            8,
            t.next + 1000 * t.sys.tenant().as_uuid().as_u128() as usize,
        ));
        t.next += 1;
        let mut tx = self.graph.tx(&t.admin, &BranchName::main()).await.unwrap();
        tx.assert_claim(
            claim(id, t.hub, format!("hub has size {}", t.next)),
            &[t.src],
            None,
            &[],
        )
        .unwrap();
        tx.commit_at(Cause::Human, "new", vec![t.src], ts())
            .await
            .unwrap();
        id
    }

    async fn detect(&self, e: &ConflictEngine, t: &Tenant, new: &[ClaimId]) -> Reads {
        self.store.take();
        e.detect(&t.sys, &BranchName::main(), new, ts())
            .await
            .unwrap();
        Reads(self.store.take())
    }

    async fn sweep(&self, e: &ConflictEngine, t: &Tenant) -> Reads {
        self.store.take();
        e.sweep(&t.sys, &BranchName::main(), ts()).await.unwrap();
        Reads(self.store.take())
    }
}

struct Reads(Vec<String>);

impl Reads {
    fn count(&self, what: &str) -> usize {
        self.0.iter().filter(|l| *l == what).count()
    }
    fn subjects(&self) -> usize {
        self.count("nodes_by_prop Claim subject")
    }
    fn status(&self) -> usize {
        self.count("nodes_by_prop Conflict status")
    }
}

#[tokio::test]
async fn engines_given_one_handle_share_the_memory() {
    let w = world();
    let mut t = w.tenant(0).await;
    let kept = ConflictKept::new();
    let (e1, e2) = (
        w.engine().with_kept(kept.clone()),
        w.engine().with_kept(kept.clone()),
    );
    let own = w.engine();

    let c1 = w.add(&mut t).await;
    let cold = w.detect(&e1, &t, &[c1]).await;
    assert!(cold.subjects() > LINKED, "cold: {}", cold.subjects());
    assert_eq!(kept.tenants(), 1);

    // The other engine, the same handle: warm.
    let c2 = w.add(&mut t).await;
    let warm = w.detect(&e2, &t, &[c2]).await;
    assert_eq!(
        warm.subjects(),
        1,
        "only the hub, the subject of the new claim"
    );
    // An engine with a memory of its own starts cold.
    let c3 = w.add(&mut t).await;
    let alone = w.detect(&own, &t, &[c3]).await;
    assert!(alone.subjects() > LINKED, "{}", alone.subjects());
    // Its own memory does not reach the handle's, nor the other way round.
    assert_eq!(kept.tenants(), 1);
    let c4 = w.add(&mut t).await;
    assert_eq!(w.detect(&own, &t, &[c4]).await.subjects(), 1);
}

#[tokio::test]
async fn a_scope_gives_engines_made_without_a_handle_the_scopes_memory() {
    let w = world();
    let mut t = w.tenant(0).await;
    let kept = ConflictKept::new();
    let make = || w.engine();
    let c1 = w.add(&mut t).await;
    let first = kept
        .scope(async {
            let e = make();
            w.detect(&e, &t, &[c1]).await
        })
        .await;
    assert!(first.subjects() > LINKED);
    // A different engine (as a job makes one every time), the same scope's handle: warm.
    let c2 = w.add(&mut t).await;
    let second = kept
        .scope(async {
            let e = make();
            w.detect(&e, &t, &[c2]).await
        })
        .await;
    assert_eq!(second.subjects(), 1);
    // Outside a scope the same kind of engine is cold.
    let c3 = w.add(&mut t).await;
    let e = make();
    assert!(w.detect(&e, &t, &[c3]).await.subjects() > LINKED);
}

#[tokio::test]
async fn the_open_conflicts_are_carried_so_a_later_sweep_reads_none_by_status() {
    let w = world();
    let mut t = w.tenant(0).await;
    let kept = ConflictKept::new();
    let e = w.engine().with_kept(kept.clone());
    let off = w.engine().with_per_subject_claim_reads();

    let first = w.sweep(&e, &t).await;
    assert_eq!(first.status(), 2, "read once, open and in review");
    w.add(&mut t).await;
    let second = w.sweep(&e, &t).await;
    assert_eq!(second.status(), 0, "carried from the log");
    // Without the memory the sweep reads them every time.
    assert_eq!(w.sweep(&off, &t).await.status(), 2);

    // A conflict that is resolved is gone from the carried set at the next head: same answer
    // as the path that reads by status.
    let sys = &t.sys;
    let store = w.graph.system_store(sys).unwrap();
    let rec = ko_store::records_of::<Conflict>(&*store, sys, &ko_store::Ref::main())
        .await
        .unwrap()
        .remove(0);
    let mut closed = rec.clone();
    closed.value.status = ConflictStatus::Dismissed;
    let mut tx = w.graph.tx(sys, &BranchName::main()).await.unwrap();
    tx.put(closed).unwrap();
    tx.commit_at(Cause::Human, "close", vec![], ts())
        .await
        .unwrap();
    let after = w.sweep(&e, &t).await;
    assert_eq!(after.status(), 0);
    let by_status = w.sweep(&off, &t).await;
    assert_eq!(by_status.status(), 2);
    // Both see no open conflict now: the sweep compares nothing and asks the model nothing.
    let before = w.model.requests().len();
    w.sweep(&e, &t).await;
    w.sweep(&off, &t).await;
    assert_eq!(w.model.requests().len(), before);
}

#[tokio::test]
async fn forgetting_a_tenant_drops_the_memory() {
    let w = world();
    let mut t = w.tenant(0).await;
    let kept = ConflictKept::new();
    let e = w.engine().with_kept(kept.clone());
    let c1 = w.add(&mut t).await;
    w.detect(&e, &t, &[c1]).await;
    assert!(kept.sizes(t.sys.tenant()).is_some());
    assert!(kept.holds_claim(t.sys.tenant(), ClaimId::from_uuid(uid(5, 2))));
    e.forget_tenant(t.sys.tenant());
    assert!(kept.sizes(t.sys.tenant()).is_none());
    assert!(!kept.holds_claim(t.sys.tenant(), ClaimId::from_uuid(uid(5, 2))));
    let c2 = w.add(&mut t).await;
    assert!(
        w.detect(&e, &t, &[c2]).await.subjects() > LINKED,
        "read afresh"
    );
    // The handle's own forget does the same.
    kept.forget_tenant(t.sys.tenant());
    assert_eq!(kept.tenants(), 0);
}

#[tokio::test]
async fn past_the_cap_the_least_recently_used_tenant_is_dropped_and_read_again_rightly() {
    let w = world();
    let mut a = w.tenant(0).await;
    let mut b = w.tenant(1).await;
    let kept = ConflictKept::with_max_tenants(1);
    assert_eq!(kept.max_tenants(), 1);
    let e = w.engine().with_kept(kept.clone());

    let a1 = w.add(&mut a).await;
    w.detect(&e, &a, &[a1]).await;
    let b1 = w.add(&mut b).await;
    w.detect(&e, &b, &[b1]).await;
    assert_eq!(kept.tenants(), 1);
    assert!(
        kept.sizes(a.sys.tenant()).is_none(),
        "A was the least recently used"
    );
    assert!(kept.sizes(b.sys.tenant()).is_some());
    // A again: cold, and the verdicts are those of a run with no memory.
    let a2 = w.add(&mut a).await;
    let again = w.detect(&e, &a, &[a2]).await;
    assert!(again.subjects() > LINKED);
    let reference = w.engine().with_per_subject_claim_reads();
    let a3 = w.add(&mut a).await;
    let with = e
        .detect(&a.sys, &BranchName::main(), &[a3], ts())
        .await
        .unwrap();
    let a4 = w.add(&mut a).await;
    let without = reference
        .detect(&a.sys, &BranchName::main(), &[a4], ts())
        .await
        .unwrap();
    assert_eq!(with.conflicts.len(), without.conflicts.len());
    assert_eq!(with.supports.len(), without.supports.len());
}
