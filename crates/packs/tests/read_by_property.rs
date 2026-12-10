//! Spec 0129: reading by property gives the answers the listings gave.
//!
//! The reference for Node and Goal targets is the Tenant selection (the listing path, unchanged),
//! cut down to the claims that hit the target, with room for every claim.

#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use ko_kernel::*;
use ko_packs::{PackConfig, PackKey, best_pack};
use ko_store::{Ref, records_of};

fn roomy() -> PackConfig {
    PackConfig {
        max_claims: 1_000,
        ..PackConfig::default()
    }
}

async fn ids(t: &T, key: &PackKey) -> Vec<Record<Claim>> {
    t.builder
        .select_claims(&t.sys(), &Ref::main(), key)
        .await
        .unwrap()
}

#[tokio::test]
async fn node_and_goal_selection_and_conflicts_match_the_listing() {
    let t = setup_with(roomy()).await;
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
    let c = t.node("Team", "Gamma", &[s1]).await;
    let goal = GoalId::new();
    t.put(
        Record::new(Goal {
            id: goal,
            kind: GoalKind::Goal,
            title: "Grow".into(),
            description: String::new(),
            parent: None,
        })
        .with_scope(s1),
    )
    .await;
    let mut tx = t.graph.tx(&t.sys(), &BranchName::main()).await.unwrap();
    tx.link(SERVES_GOAL, b, goal.into());
    tx.link(SERVES_GOAL, c, goal.into());
    tx.commit_at(Cause::Human, "link", Vec::new(), ts())
        .await
        .unwrap();

    let (a1, _) = t.claim(a, "a one", 0.9, &[], &[s1]).await;
    let (a2, _) = t.claim(a, "a two", 0.3, &[], &[s1]).await;
    let (a3, _) = t.claim(a, "a three", 0.25, &["confidential"], &[s1]).await;
    let (a4, _) = t.claim(a, "a elsewhere", 0.9, &[], &[s2]).await;
    let (b1, _) = t.claim(b, "b one", 0.8, &[], &[s1]).await;
    let (b2, _) = t.claim(b, "b two", 0.22, &[], &[s1]).await;
    let (c1, _) = t.claim(c, "c one", 0.7, &[], &[s1]).await;
    let (g1, _) = t.claim(goal.into(), "goal itself", 0.6, &[], &[s1]).await;
    let (ba, _) = t
        .claim_full(
            b,
            ClaimObject::Node(a),
            "b about a",
            0.5,
            ClaimKind::Perception,
            &[],
            &[s1],
        )
        .await;
    // Conflicts of every status, label and scope shape, some naming claims of several targets.
    let open = t
        .conflict(&[a1, b1], "open", &[], &[s1], ConflictStatus::Open)
        .await;
    t.conflict(&[a2, b2], "in review", &[], &[], ConflictStatus::InReview)
        .await;
    t.conflict(&[a1, c1], "resolved", &[], &[s1], ConflictStatus::Resolved)
        .await;
    t.conflict(
        &[a2, g1],
        "dismissed",
        &[],
        &[s1],
        ConflictStatus::Dismissed,
    )
    .await;
    t.conflict(
        &[a3, ba],
        "labelled",
        &["confidential"],
        &[s1],
        ConflictStatus::Open,
    )
    .await;
    t.conflict(&[a4, a1], "other scope", &[], &[s2], ConflictStatus::Open)
        .await;
    t.conflict(&[ba, g1], "open 2", &[], &[s1], ConflictStatus::Open)
        .await;

    let store = t.graph.system_store(&t.sys()).unwrap();
    let all_conflicts = records_of::<Conflict>(&*store, &t.sys(), &Ref::main())
        .await
        .unwrap();
    let serves = |n: NodeId| {
        let store = store.clone();
        let sys = t.sys();
        async move {
            store
                .edges_from(&sys, &Ref::main(), n, Some(SERVES_GOAL))
                .await
                .unwrap()
                .iter()
                .any(|e| e.to == NodeId::from(goal))
        }
    };

    for scope in [s1, s2] {
        for profile in [&[][..], &["confidential"]] {
            let tenant = ids(&t, &t.key(scope, PackTarget::Tenant, profile)).await;
            let mut targets = vec![
                PackTarget::Node(a),
                PackTarget::Node(b),
                PackTarget::Node(c),
            ];
            targets.push(PackTarget::Goal(goal));
            targets.push(PackTarget::Node(NodeId::new()));
            for target in targets {
                let mut expected = Vec::new();
                for r in &tenant {
                    let subject = r.value.subject;
                    let hit = match &target {
                        PackTarget::Node(n) => {
                            subject == *n
                                || matches!(&r.value.object, ClaimObject::Node(o) if o == n)
                        }
                        PackTarget::Goal(g) => subject == NodeId::from(*g) || serves(subject).await,
                        _ => unreachable!(),
                    };
                    if hit {
                        expected.push(r.clone());
                    }
                }
                let key = t.key(scope, target.clone(), profile);
                let got = ids(&t, &key).await;
                assert_eq!(got, expected, "{target:?} {scope} {profile:?}");

                // The conflicts of a pack: the listing's answer.
                let sel: std::collections::BTreeSet<_> =
                    expected.iter().map(|c| c.value.id).collect();
                let mut want: Vec<ConflictId> = all_conflicts
                    .iter()
                    .filter(|c| {
                        matches!(
                            c.value.status,
                            ConflictStatus::Open | ConflictStatus::InReview
                        ) && c.value.claims.iter().any(|id| sel.contains(id))
                            && c.labels.is_subset(&key.profile)
                            && (c.scopes.is_empty() || c.scopes.contains(&key.scope))
                    })
                    .map(|c| c.value.id)
                    .collect();
                want.sort();
                let pack = t.builder.build(&t.sys(), &key, ts()).await.unwrap();
                match pack {
                    Some(p) => {
                        let cited: Vec<ClaimId> = expected.iter().map(|c| c.value.id).collect();
                        assert_eq!(p.citations, cited);
                        assert_eq!(p.open_conflicts, want, "{target:?} {scope} {profile:?}");
                    }
                    None => assert!(expected.is_empty()),
                }
            }
        }
    }
    // A contested claim is still ranked by its belief before the penalty: b1 (0.8, in `open`)
    // and the open conflict is listed for a Node pack of `a`.
    let pack = t
        .builder
        .build(&t.sys(), &t.key(s1, PackTarget::Node(a), &[]), ts())
        .await
        .unwrap()
        .unwrap();
    assert!(pack.open_conflicts.contains(&open));
}

/// `best_pack` still reads the Pack listing (the view has no read by property). Pinned: the
/// answer for every target kind, including a pack whose profile `profiles()` no longer produces.
#[tokio::test]
async fn best_pack_is_unchanged_for_every_target_kind_and_a_retired_profile() {
    let t = setup().await;
    let s = t.tenant_scope();
    let n = t.node("Team", "Alpha", &[s]).await;
    let goal = GoalId::new();
    t.put(
        Record::new(Goal {
            id: goal,
            kind: GoalKind::Goal,
            title: "Grow".into(),
            description: String::new(),
            parent: None,
        })
        .with_scope(s),
    )
    .await;
    let mut tx = t.graph.tx(&t.sys(), &BranchName::main()).await.unwrap();
    tx.link(SERVES_GOAL, n, goal.into());
    tx.commit_at(Cause::Human, "link", Vec::new(), ts())
        .await
        .unwrap();
    t.claim(n, "open", 0.9, &[], &[s]).await;
    t.claim(n, "conf", 0.9, &["confidential"], &[s]).await;

    let targets = [
        PackTarget::Tenant,
        PackTarget::Node(n),
        PackTarget::Type(TypeName::new("Team")),
        PackTarget::Goal(goal),
    ];
    let mut built = std::collections::BTreeMap::new();
    for (i, target) in targets.iter().enumerate() {
        for p in [&[][..], &["confidential"]] {
            let pack = t
                .builder
                .build(&t.sys(), &t.key(s, target.clone(), p), ts())
                .await
                .unwrap()
                .unwrap();
            built.insert((i, p.len()), pack.id);
        }
    }
    // The profile {finance, confidential} is not produced by `profiles()` (no role carries it),
    // yet a pack may exist for it (a role since removed, or a pack built by hand).
    let odd: &[&str] = &["confidential", "finance"];
    let produced = t.builder.profiles(&t.sys(), &Ref::main()).await.unwrap();
    assert!(!produced.contains(&labels(odd)), "{produced:?}");
    t.claim(n, "fin", 0.9, &["finance"], &[s]).await;
    let mut odd_ids = Vec::new();
    for target in &targets {
        let pack = t
            .builder
            .build(&t.sys(), &t.key(s, target.clone(), odd), ts())
            .await
            .unwrap()
            .unwrap();
        odd_ids.push(pack.id);
    }
    let view = t.graph.view(&t.sys(), &Ref::main()).await.unwrap();
    for (i, target) in targets.iter().enumerate() {
        let got = best_pack(&view, target).await.unwrap().unwrap();
        assert_eq!(got.value.id, odd_ids[i], "retired profile: {target:?}");
    }
    // A reader cleared only for {confidential} does not get it and still gets theirs.
    let lead = t.add_person("Lee", &["lead"]).await;
    let view = t
        .graph
        .view(&t.person_ctx(lead), &Ref::main())
        .await
        .unwrap();
    for (i, target) in targets.iter().enumerate() {
        let got = best_pack(&view, target).await.unwrap().unwrap();
        assert_eq!(got.value.id, built[&(i, 1)], "lead: {target:?}");
    }
}
