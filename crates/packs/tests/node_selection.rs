//! Spec 0137: the Node-target selection reads claims by subject and by object node. The claims
//! chosen, their order and the cut are what the old Claim listing gave. The expectation here is
//! computed from the fixture's own bookkeeping, not with the code under test.

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeSet;

use common::*;
use ko_kernel::*;
use ko_packs::PackConfig;
use ko_store::{Ref, get_record};

struct Made {
    id: ClaimId,
    subject: NodeId,
    object_node: Option<NodeId>,
    p: f64,
    scope: ScopeId,
    active: bool,
}

/// Selection as the spec states it, from the fixture's own list: active, in the scope, at least
/// `min` probable, about the node or naming it; best first; one per subject (they share a
/// predicate here) before the rest; at most `max`.
fn expected(made: &[Made], node: NodeId, scope: ScopeId, min: f64, max: usize) -> Vec<ClaimId> {
    let mut hits: Vec<&Made> = made
        .iter()
        .filter(|m| m.active && m.scope == scope && m.p >= min)
        .filter(|m| m.subject == node || m.object_node == Some(node))
        .collect();
    hits.sort_by(|a, b| b.p.total_cmp(&a.p));
    let mut chosen: BTreeSet<ClaimId> = BTreeSet::new();
    let mut subjects = BTreeSet::new();
    for m in &hits {
        if chosen.len() < max && subjects.insert(m.subject) {
            chosen.insert(m.id);
        }
    }
    for m in &hits {
        if chosen.len() < max {
            chosen.insert(m.id);
        }
    }
    hits.iter()
        .map(|m| m.id)
        .filter(|id| chosen.contains(id))
        .collect()
}

#[tokio::test]
async fn node_selection_is_what_the_listing_gave() {
    let t = setup_with(PackConfig {
        max_claims: 1_000,
        ..PackConfig::default()
    })
    .await;
    let s1 = t.tenant_scope();
    let s2 = t
        .graph
        .view(&t.admin_ctx(), &Ref::main())
        .await
        .unwrap()
        .scope_for(&ScopeKind::PersonProfile(t.admin))
        .unwrap();
    let a = t.node("Team", "Alpha", &[s1]).await;
    let b = t.node("Team", "Beta", &[s1]).await;
    let z = t.node("Team", "Zeta", &[s1]).await;

    let mut made: Vec<Made> = Vec::new();
    // (subject, object, p, scope)
    let specs: Vec<(NodeId, ClaimObject, f64, ScopeId)> = vec![
        // about a
        (a, ClaimObject::Value(serde_json::json!(1)), 0.91, s1),
        (a, ClaimObject::Value(serde_json::json!("x")), 0.81, s1),
        // naming a as object
        (b, ClaimObject::Node(a), 0.71, s1),
        (z, ClaimObject::Node(a), 0.61, s1),
        (b, ClaimObject::Node(a), 0.41, s1),
        // both
        (a, ClaimObject::Node(a), 0.96, s1),
        // neither
        (b, ClaimObject::Node(z), 0.99, s1),
        (z, ClaimObject::Value(serde_json::json!(2)), 0.55, s1),
        // a plain value that merely looks like a node reference
        (
            b,
            ClaimObject::Value(serde_json::json!({ "node": a.to_string() })),
            0.97,
            s1,
        ),
        // right node, wrong scope; too improbable
        (b, ClaimObject::Node(a), 0.93, s2),
        (a, ClaimObject::Value(serde_json::json!(3)), 0.11, s1),
        // to be superseded below
        (z, ClaimObject::Node(a), 0.88, s1),
    ];
    for (i, (subject, object, p, scope)) in specs.into_iter().enumerate() {
        let object_node = match &object {
            ClaimObject::Node(n) => Some(*n),
            ClaimObject::Value(_) => None,
        };
        let (id, _) = t
            .claim_full(
                subject,
                object,
                &format!("claim {i}"),
                p,
                ClaimKind::Fact,
                &[],
                &[scope],
            )
            .await;
        made.push(Made {
            id,
            subject,
            object_node,
            p,
            scope,
            active: true,
        });
    }
    let last = made.last_mut().unwrap();
    let store = t.graph.system_store(&t.sys()).unwrap();
    let mut rec = get_record::<Claim>(&*store, &t.sys(), &Ref::main(), last.id.into())
        .await
        .unwrap()
        .unwrap();
    rec.value.status = ClaimStatus::Superseded;
    t.put(rec).await;
    last.active = false;

    let min = PackConfig::default().min_probability;
    for scope in [s1, s2] {
        for target in [a, b, z, NodeId::new()] {
            for max in [1_000, 3, 2, 1] {
                let key = t.key(scope, PackTarget::Node(target), &[]);
                let config = PackConfig {
                    max_claims: max,
                    ..PackConfig::default()
                };
                let builder = ko_packs::PackBuilder::new(t.graph.clone(), t.model.clone(), config);
                let got: Vec<ClaimId> = builder
                    .select_claims(&t.sys(), &Ref::main(), &key)
                    .await
                    .unwrap()
                    .iter()
                    .map(|c| c.value.id)
                    .collect();
                assert_eq!(
                    got,
                    expected(&made, target, scope, min, max),
                    "target {target:?} scope {scope} max {max}"
                );
            }
        }
    }
    // The fixture does exercise each shape for `a`: about, naming, both, in that selection.
    let key = t.key(s1, PackTarget::Node(a), &[]);
    let got = t
        .builder
        .select_claims(&t.sys(), &Ref::main(), &key)
        .await
        .unwrap();
    assert_eq!(
        got.len(),
        6,
        "{:?}",
        got.iter().map(|c| &c.value.statement).collect::<Vec<_>>()
    );
}
