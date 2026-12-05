#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use ko_kernel::*;
use ko_packs::{PackBuilder, PackConfig, PackError, best_pack};
use ko_store::{Ref, get_record};
use std::sync::Arc;

#[tokio::test]
async fn profiles_from_roles() {
    let t = setup().await;
    t.role("fin", &["finance"]).await;
    t.role("fin2", &["finance"]).await;
    t.role("both", &["finance", "hr"]).await;
    let profiles = t.builder.profiles(&t.sys(), &Ref::main()).await.unwrap();
    assert_eq!(
        profiles,
        vec![
            labels(&[]),
            labels(&["confidential"]),
            labels(&["finance"]),
            labels(&["finance", "hr"]),
        ]
    );
    let capped = PackBuilder2::capped(2).await;
    let profiles = capped.0.profiles(&capped.1, &Ref::main()).await.unwrap();
    assert_eq!(profiles, vec![labels(&[]), labels(&["confidential"])]);
}

struct PackBuilder2;
impl PackBuilder2 {
    async fn capped(n: usize) -> (PackBuilder, TenantCtx) {
        let t = setup_with(PackConfig {
            max_profiles: n,
            ..PackConfig::default()
        })
        .await;
        t.role("fin", &["finance"]).await;
        (t.builder, ctx_for(t.tenant, Actor::System))
    }
}

#[tokio::test]
async fn select_claims_by_target_scope_profile_and_threshold() {
    let t = setup().await;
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
    let other = t.node("Project", "Apollo", &[s1]).await;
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

    let (c_hi, _) = t.claim(a, "alpha high", 0.9, &[], &[s1]).await;
    let (c_mid, _) = t.claim(a, "alpha mid", 0.5, &[], &[s1]).await;
    let (c_low, _) = t.claim(a, "alpha low", 0.1, &[], &[s1]).await;
    let (c_secret, _) = t
        .claim(a, "alpha secret", 0.95, &["confidential"], &[s1])
        .await;
    let (c_other_scope, _) = t.claim(a, "alpha elsewhere", 0.9, &[], &[s2]).await;
    let (c_b, _) = t
        .claim_full(
            b,
            ClaimObject::Node(a),
            "beta about alpha",
            0.6,
            ClaimKind::Perception,
            &[],
            &[s1],
        )
        .await;
    let (c_proj, _) = t.claim(other, "project", 0.7, &[], &[s1]).await;

    // serves_goal edge from b to the goal.
    let mut tx = t.graph.tx(&t.sys(), &BranchName::main()).await.unwrap();
    tx.link(SERVES_GOAL, b, goal.into());
    tx.commit_at(Cause::Human, "link", Vec::new(), ts())
        .await
        .unwrap();

    let ids = |recs: Vec<Record<Claim>>| recs.into_iter().map(|r| r.value.id).collect::<Vec<_>>();
    let sel = |scope, target, profile: &[&str]| {
        let key = t.key(scope, target, profile);
        let t = &t;
        async move {
            ids(t
                .builder
                .select_claims(&t.sys(), &Ref::main(), &key)
                .await
                .unwrap())
        }
    };

    // Node target: subject or object; belief ordered; threshold and scope applied.
    assert_eq!(
        sel(s1, PackTarget::Node(a), &[]).await,
        vec![c_hi, c_b, c_mid]
    );
    // A higher profile adds the secret claim, best first.
    assert_eq!(
        sel(s1, PackTarget::Node(a), &["confidential"]).await,
        vec![c_secret, c_hi, c_b, c_mid]
    );
    // Other scope sees only its own claim.
    assert_eq!(sel(s2, PackTarget::Node(a), &[]).await, vec![c_other_scope]);
    // Type target.
    assert_eq!(
        sel(s1, PackTarget::Type(TypeName::new("Team")), &[]).await,
        vec![c_hi, c_b, c_mid]
    );
    // Tenant target: everything in scope above threshold.
    assert_eq!(
        sel(s1, PackTarget::Tenant, &[]).await,
        vec![c_hi, c_proj, c_b, c_mid]
    );
    // Goal target: via serves_goal.
    assert_eq!(sel(s1, PackTarget::Goal(goal), &[]).await, vec![c_b]);
    let all = sel(s1, PackTarget::Tenant, &["confidential"]).await;
    assert!(!all.contains(&c_low));

    // max_claims cuts to the best.
    let small = setup_with(PackConfig {
        max_claims: 1,
        ..PackConfig::default()
    })
    .await;
    let n = small.node("Team", "A", &[small.tenant_scope()]).await;
    let (best, _) = small
        .claim(n, "best", 0.9, &[], &[small.tenant_scope()])
        .await;
    small
        .claim(n, "worse", 0.5, &[], &[small.tenant_scope()])
        .await;
    let key = small.key(small.tenant_scope(), PackTarget::Node(n), &[]);
    let got = small
        .builder
        .select_claims(&small.sys(), &Ref::main(), &key)
        .await
        .unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].value.id, best);

    // Unknown scope is an error.
    let bad = t.key(ScopeId::new(), PackTarget::Tenant, &[]);
    assert!(matches!(
        t.builder.select_claims(&t.sys(), &Ref::main(), &bad).await,
        Err(PackError::UnknownScope(_))
    ));
}

#[tokio::test]
async fn build_writes_pack_with_citations_and_conflicts() {
    let t = setup().await;
    let s = t.tenant_scope();
    let n = t.node("Team", "Alpha", &[s]).await;
    let (c1, _) = t.claim(n, "Alpha ships weekly", 0.9, &[], &[s]).await;
    let (c2, _) = t
        .claim_full(
            n,
            ClaimObject::Value(serde_json::json!(2)),
            "Alpha ships monthly",
            0.6,
            ClaimKind::Perception,
            &[],
            &[s],
        )
        .await;
    let open = t
        .conflict(
            &[c1, c2],
            "cadence disagrees",
            &[],
            &[s],
            ConflictStatus::Open,
        )
        .await;
    let review = t
        .conflict(&[c2], "in review one", &[], &[s], ConflictStatus::InReview)
        .await;
    let _resolved = t
        .conflict(&[c1], "resolved one", &[], &[s], ConflictStatus::Resolved)
        .await;
    let _secret = t
        .conflict(
            &[c1],
            "secret conflict",
            &["confidential"],
            &[s],
            ConflictStatus::Open,
        )
        .await;

    let key = t.key(s, PackTarget::Node(n), &[]);
    let pack = t
        .builder
        .build(&t.sys(), &key, ts())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pack.id, key.pack_id());
    assert_eq!(pack.citations, vec![c1, c2]);
    let mut want = vec![open, review];
    want.sort();
    assert_eq!(pack.open_conflicts, want);
    assert_eq!(pack.summary, "Summary [1]");
    assert_eq!(pack.built_at, ts());
    assert_eq!(pack.label_set, labels(&[]));

    // Stored as a node with labels = profile and scopes = {scope}.
    let store = t.graph.system_store(&t.sys()).unwrap();
    let stored = get_record::<Pack>(&*store, &t.sys(), &Ref::main(), pack.id.into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.value, pack);
    assert_eq!(stored.labels, labels(&[]));
    assert_eq!(stored.scopes, [s].into_iter().collect());
    let log = store.log(&t.sys(), &Ref::main(), 1).await.unwrap();
    assert!(matches!(&log[0].meta.cause, Cause::System { job } if job == "packs"));

    // The prompt numbers claims, tags perceptions, lists conflicts, forbids side-taking.
    let reqs = t.model.requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].purpose, ko_models::Purpose::Summary);
    assert!(reqs[0].json_schema.is_some());
    let text = &reqs[0].messages[0].content;
    assert!(text.contains("[1] (fact, 90%) Alpha ships weekly"));
    assert!(text.contains("[2] (perception, 60%) Alpha ships monthly"));
    assert!(text.contains("cadence disagrees"));
    assert!(text.contains("in review one"));
    assert!(!text.contains("resolved one"));
    assert!(!text.contains("secret conflict"));
    assert!(text.contains("Alpha (type Team)"));
    assert!(text.contains("State disagreements"));
}

#[tokio::test]
async fn prompt_contains_only_selected_claims() {
    let t = setup().await;
    let s = t.tenant_scope();
    let other_scope = t
        .graph
        .view(&t.admin_ctx(), &Ref::main())
        .await
        .unwrap()
        .scope_for(&ScopeKind::PersonPrivate(t.admin))
        .unwrap();
    let n = t.node("Team", "Alpha", &[s]).await;
    t.claim(n, "public fact", 0.9, &[], &[s]).await;
    t.claim(n, "TOPSECRET-LABEL", 0.9, &["confidential"], &[s])
        .await;
    t.claim(n, "TOPSECRET-SCOPE", 0.9, &[], &[other_scope])
        .await;
    t.claim(n, "TOPSECRET-LOWPROB", 0.05, &[], &[s]).await;
    let (hidden, _) = t
        .claim(n, "TOPSECRET-BOTH", 0.9, &["confidential"], &[s])
        .await;
    t.conflict(
        &[hidden],
        "TOPSECRET-CONFLICT",
        &["confidential"],
        &[s],
        ConflictStatus::Open,
    )
    .await;

    for target in [
        PackTarget::Node(n),
        PackTarget::Tenant,
        PackTarget::Type(TypeName::new("Team")),
    ] {
        let key = t.key(s, target, &[]);
        t.builder
            .build(&t.sys(), &key, ts())
            .await
            .unwrap()
            .unwrap();
    }
    let sent = t.sent_text();
    assert!(sent.contains("public fact"));
    assert!(!sent.contains("TOPSECRET"), "leak: {sent}");

    // The confidential profile does get the confidential claim, never the other scope's.
    let key = t.key(s, PackTarget::Node(n), &["confidential"]);
    let pack = t
        .builder
        .build(&t.sys(), &key, ts())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pack.citations.len(), 3);
    let sent = t.sent_text();
    assert!(sent.contains("TOPSECRET-LABEL"));
    assert!(sent.contains("TOPSECRET-BOTH"));
    assert!(sent.contains("TOPSECRET-CONFLICT"));
    assert!(!sent.contains("TOPSECRET-SCOPE"));
    assert!(!sent.contains("TOPSECRET-LOWPROB"));
}

#[tokio::test]
async fn restricted_pack_unreadable_without_clearance() {
    let t = setup().await;
    let s = t.tenant_scope();
    let n = t.node("Team", "Alpha", &[s]).await;
    t.claim(n, "open", 0.9, &[], &[s]).await;
    t.claim(n, "restricted", 0.9, &["confidential"], &[s]).await;
    let open_pack = t
        .builder
        .build(&t.sys(), &t.key(s, PackTarget::Tenant, &[]), ts())
        .await
        .unwrap()
        .unwrap();
    let conf_pack = t
        .builder
        .build(
            &t.sys(),
            &t.key(s, PackTarget::Tenant, &["confidential"]),
            ts(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_ne!(open_pack.id, conf_pack.id);

    let member = t.add_person("Mia", &["member"]).await;
    let lead = t.add_person("Lee", &["lead"]).await;
    let view = t
        .graph
        .view(&t.person_ctx(member), &Ref::main())
        .await
        .unwrap();
    let got = best_pack(&view, &PackTarget::Tenant)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.value.id, open_pack.id);
    // The restricted pack node itself is invisible to the member.
    assert!(view.node(conf_pack.id.into()).await.unwrap().is_none());

    let view = t
        .graph
        .view(&t.person_ctx(lead), &Ref::main())
        .await
        .unwrap();
    let got = best_pack(&view, &PackTarget::Tenant)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.value.id, conf_pack.id);

    // Only a restricted pack exists for this target: the member gets None.
    let n2 = t.node("Project", "Secret", &[s]).await;
    t.claim(n2, "only restricted", 0.9, &["confidential"], &[s])
        .await;
    t.builder
        .build(
            &t.sys(),
            &t.key(s, PackTarget::Node(n2), &["confidential"]),
            ts(),
        )
        .await
        .unwrap()
        .unwrap();
    let view = t
        .graph
        .view(&t.person_ctx(member), &Ref::main())
        .await
        .unwrap();
    assert!(
        best_pack(&view, &PackTarget::Node(n2))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn private_scope_pack_owner_only() {
    let t = setup().await;
    let mia = t.add_person("Mia", &["member"]).await;
    let other = t.add_person("Otto", &["member"]).await;
    let private = t
        .graph
        .view(&t.person_ctx(mia), &Ref::main())
        .await
        .unwrap()
        .scope_for(&ScopeKind::PersonPrivate(mia))
        .unwrap();
    let n = t.node("Team", "Alpha", &[]).await;
    t.claim(n, "mia's private note", 0.9, &[], &[private]).await;
    t.builder
        .build(&t.sys(), &t.key(private, PackTarget::Node(n), &[]), ts())
        .await
        .unwrap()
        .unwrap();
    // A tenant-scope pack of the same target contains nothing of the private claim.
    assert!(
        t.builder
            .build(
                &t.sys(),
                &t.key(t.tenant_scope(), PackTarget::Node(n), &[]),
                ts()
            )
            .await
            .unwrap()
            .is_none()
    );
    assert!(!t.sent_text().is_empty());

    for (who, expect) in [(mia, true), (other, false), (t.admin, false)] {
        let view = t
            .graph
            .view(&t.person_ctx(who), &Ref::main())
            .await
            .unwrap();
        let got = best_pack(&view, &PackTarget::Node(n)).await.unwrap();
        assert_eq!(got.is_some(), expect);
    }
}

#[tokio::test]
async fn best_pack_prefers_largest_cleared_profile() {
    let t = setup().await;
    t.role("fin", &["finance"]).await;
    let s = t.tenant_scope();
    let n = t.node("Team", "Alpha", &[s]).await;
    t.claim(n, "open", 0.9, &[], &[s]).await;
    t.claim(n, "conf", 0.9, &["confidential"], &[s]).await;
    t.claim(n, "fin", 0.9, &["finance"], &[s]).await;
    let mut ids = std::collections::BTreeMap::new();
    for p in [
        &[][..],
        &["confidential"],
        &["finance"],
        &["confidential", "finance"],
    ] {
        let pack = t
            .builder
            .build(&t.sys(), &t.key(s, PackTarget::Tenant, p), ts())
            .await
            .unwrap()
            .unwrap();
        ids.insert(p.join(","), pack.id);
    }
    let lead = t.add_person("Lee", &["lead"]).await; // confidential only
    let member = t.add_person("Mia", &["member"]).await;
    let view = t
        .graph
        .view(&t.person_ctx(lead), &Ref::main())
        .await
        .unwrap();
    let got = best_pack(&view, &PackTarget::Tenant)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.value.id, ids["confidential"]);
    let view = t
        .graph
        .view(&t.person_ctx(member), &Ref::main())
        .await
        .unwrap();
    let got = best_pack(&view, &PackTarget::Tenant)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.value.id, ids[""]);
    // System (all-cleared) gets the largest profile.
    let view = t.graph.view(&t.sys(), &Ref::main()).await.unwrap();
    let got = best_pack(&view, &PackTarget::Tenant)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.value.id, ids["confidential,finance"]);
    // No pack for another target.
    assert!(
        best_pack(&view, &PackTarget::Node(n))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn empty_selection_deletes_existing_pack() {
    let t = setup().await;
    let s = t.tenant_scope();
    let n = t.node("Team", "Alpha", &[s]).await;
    let key = t.key(s, PackTarget::Node(n), &[]);
    // Nothing yet: nothing written.
    let before = t.head().await;
    assert!(
        t.builder
            .build(&t.sys(), &key, ts())
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(t.head().await, before);

    let (cid, _) = t.claim(n, "soon gone", 0.9, &[], &[s]).await;
    t.builder
        .build(&t.sys(), &key, ts())
        .await
        .unwrap()
        .unwrap();
    let store = t.graph.system_store(&t.sys()).unwrap();
    assert!(
        store
            .get_node(&t.sys(), &Ref::main(), key.pack_id().into())
            .await
            .unwrap()
            .is_some()
    );

    // Retract the claim.
    let rec = get_record::<Claim>(&*store, &t.sys(), &Ref::main(), cid.into())
        .await
        .unwrap()
        .unwrap();
    let mut retracted = rec.clone();
    retracted.value.status = ClaimStatus::Retracted;
    t.put(retracted).await;
    assert!(
        t.builder
            .build(&t.sys(), &key, ts())
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .get_node(&t.sys(), &Ref::main(), key.pack_id().into())
            .await
            .unwrap()
            .is_none()
    );
    // And again: nothing to delete, nothing written.
    let head = t.head().await;
    assert!(
        t.builder
            .build(&t.sys(), &key, ts())
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(t.head().await, head);
}

#[tokio::test]
async fn unchanged_input_skips_model_call() {
    let t = setup().await;
    let s = t.tenant_scope();
    let n = t.node("Team", "Alpha", &[s]).await;
    let (cid, _) = t.claim(n, "stable", 0.9, &[], &[s]).await;
    let key = t.key(s, PackTarget::Node(n), &[]);
    let first = t
        .builder
        .build(&t.sys(), &key, ts())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(t.model.requests().len(), 1);
    let head = t.head().await;

    // Unrelated change: still skipped, no commit.
    t.node("Team", "Beta", &[s]).await;
    let head2 = t.head().await;
    let again = t
        .builder
        .build(&t.sys(), &key, ts())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(again, first);
    assert_eq!(t.model.requests().len(), 1);
    assert_eq!(t.head().await, head2);
    assert_ne!(head, head2);

    // A cited claim changing its belief (same citations) rebuilds.
    let store = t.graph.system_store(&t.sys()).unwrap();
    let mut rec = get_record::<Claim>(&*store, &t.sys(), &Ref::main(), cid.into())
        .await
        .unwrap()
        .unwrap();
    rec.value.belief = LogOdds::from_probability(0.8);
    t.put(rec).await;
    t.builder
        .build(&t.sys(), &key, ts())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(t.model.requests().len(), 2);
}

#[tokio::test]
async fn stale_after_maps_claims_to_keys() {
    let t = setup().await;
    let s = t.tenant_scope();
    let n = t.node("Team", "Alpha", &[s]).await;
    let (_, commit) = t.claim(n, "a claim", 0.9, &[], &[s]).await;
    let keys = t.builder.stale_after(&t.sys(), &commit).await.unwrap();
    let mut want = Vec::new();
    for profile in [&[][..], &["confidential"]] {
        for target in [
            PackTarget::Tenant,
            PackTarget::Node(n),
            PackTarget::Type(TypeName::new("Team")),
        ] {
            want.push(t.key(s, target, profile));
        }
    }
    assert_eq!(keys.len(), want.len());
    for k in &want {
        assert!(keys.contains(k), "missing {k:?}");
    }
    // Sorted and deduplicated.
    let mut sorted: Vec<_> = keys.iter().map(|k| (k.scope, k.profile.key())).collect();
    let n_before = sorted.len();
    sorted.sort();
    assert_eq!(sorted.len(), n_before);

    // A confidential claim only maps to profiles covering its labels.
    let (_, commit) = t
        .claim(n, "secret claim", 0.9, &["confidential"], &[s])
        .await;
    let keys = t.builder.stale_after(&t.sys(), &commit).await.unwrap();
    assert_eq!(keys.len(), 3);
    assert!(keys.iter().all(|k| k.profile == labels(&["confidential"])));

    // A claim in no scope maps to nothing; a conflict maps through its claims.
    let (c, _) = t.claim(n, "scoped", 0.9, &[], &[s]).await;
    let conflict_commit = {
        let cid = t.conflict(&[c], "x", &[], &[s], ConflictStatus::Open).await;
        let store = t.graph.system_store(&t.sys()).unwrap();
        let log = store.log(&t.sys(), &Ref::main(), 1).await.unwrap();
        assert!(log[0].changed_nodes.contains(&cid.into()));
        log[0].clone()
    };
    let keys = t
        .builder
        .stale_after(&t.sys(), &conflict_commit)
        .await
        .unwrap();
    assert_eq!(keys.len(), 6);
}

#[tokio::test]
async fn pack_only_commit_is_not_stale() {
    let t = setup().await;
    let s = t.tenant_scope();
    let n = t.node("Team", "Alpha", &[s]).await;
    t.claim(n, "a claim", 0.9, &[], &[s]).await;
    t.builder
        .build(&t.sys(), &t.key(s, PackTarget::Node(n), &[]), ts())
        .await
        .unwrap()
        .unwrap();
    let store = t.graph.system_store(&t.sys()).unwrap();
    let commit = store
        .log(&t.sys(), &Ref::main(), 1)
        .await
        .unwrap()
        .remove(0);
    assert!(!commit.changed_nodes.is_empty());
    assert!(
        t.builder
            .stale_after(&t.sys(), &commit)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        t.builder
            .refresh(&t.sys(), &commit, ts())
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn refresh_rebuilds_stale_packs() {
    let t = setup().await;
    let s = t.tenant_scope();
    let n = t.node("Team", "Alpha", &[s]).await;
    let (_, commit) = t.claim(n, "first", 0.9, &[], &[s]).await;
    let packs = t.builder.refresh(&t.sys(), &commit, ts()).await.unwrap();
    // 3 targets x 2 profiles, each with a claim visible to it.
    assert_eq!(packs.len(), 6);
    assert_eq!(t.model.requests().len(), 6);

    let (_, commit) = t.claim(n, "second", 0.8, &[], &[s]).await;
    let packs = t.builder.refresh(&t.sys(), &commit, ts()).await.unwrap();
    assert_eq!(packs.len(), 6);
    assert!(packs.iter().all(|p| p.citations.len() == 2));
    let view = t.graph.view(&t.sys(), &Ref::main()).await.unwrap();
    let best = best_pack(&view, &PackTarget::Node(n))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(best.value.citations.len(), 2);

    // Refreshing the same commit again changes nothing and calls no model.
    let calls = t.model.requests().len();
    let head = t.head().await;
    t.builder.refresh(&t.sys(), &commit, ts()).await.unwrap();
    assert_eq!(t.model.requests().len(), calls);
    assert_eq!(t.head().await, head);
}

#[tokio::test]
async fn requires_system_ctx() {
    let t = setup().await;
    let s = t.tenant_scope();
    let n = t.node("Team", "Alpha", &[s]).await;
    let (_, commit) = t.claim(n, "a claim", 0.9, &[], &[s]).await;
    let key = t.key(s, PackTarget::Node(n), &[]);
    let admin = t.admin_ctx();
    let not_system = |e: PackError| matches!(e, PackError::Graph(ko_graph::GraphError::NotSystem));
    assert!(not_system(
        t.builder.build(&admin, &key, ts()).await.unwrap_err()
    ));
    assert!(not_system(
        t.builder.stale_after(&admin, &commit).await.unwrap_err()
    ));
    assert!(not_system(
        t.builder.refresh(&admin, &commit, ts()).await.unwrap_err()
    ));
    assert!(t.model.requests().is_empty());
}

#[tokio::test]
async fn refresh_skips_a_pack_whose_summary_fails_and_continues() {
    use ko_models::{ChatResponse, MockChat, Usage};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let t = setup().await;
    let s = t.tenant_scope();
    let n = t.node("Team", "Alpha", &[s]).await;
    let (_, commit) = t.claim(n, "first", 0.9, &[], &[s]).await;

    // The first summary comes back without its `summary` field, also when asked again (spec
    // 0060 asks once more); the others are fine.
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let model = Arc::new(MockChat::new().with_handler(move |_| {
        let json = if seen.fetch_add(1, Ordering::SeqCst) < 2 {
            serde_json::json!({})
        } else {
            serde_json::json!({ "summary": "Summary [1]" })
        };
        Ok(ChatResponse {
            text: String::new(),
            json: Some(json),
            usage: Usage::default(),
            model: "mock".into(),
        })
    }));
    let builder = PackBuilder::new(t.graph.clone(), model.clone(), PackConfig::default());

    let packs = builder.refresh(&t.sys(), &commit, ts()).await.unwrap();
    // 3 targets x 2 profiles were stale; one could not be summarised, after a second ask.
    assert_eq!(model.requests().len(), 7);
    assert_eq!(packs.len(), 5);
    let view = t.graph.view(&t.sys(), &Ref::main()).await.unwrap();
    assert_eq!(view.records::<Pack>().await.unwrap().len(), 5);

    // `build` itself still reports the failure to a caller that asked for one pack.
    let t2 = setup().await;
    let s2 = t2.tenant_scope();
    let n2 = t2.node("Team", "Beta", &[s2]).await;
    t2.claim(n2, "x", 0.9, &[], &[s2]).await;
    let failing = Arc::new(MockChat::new().with_handler(|_| {
        Ok(ChatResponse {
            text: String::new(),
            json: Some(serde_json::json!({})),
            usage: Usage::default(),
            model: "mock".into(),
        })
    }));
    let builder = PackBuilder::new(t2.graph.clone(), failing, PackConfig::default());
    let key = t2.key(s2, PackTarget::Node(n2), &[]);
    assert!(matches!(
        builder.build(&t2.sys(), &key, ts()).await,
        Err(ko_packs::PackError::Model(_))
    ));
    assert!(
        builder
            .build_or_skip(&t2.sys(), &key, ts())
            .await
            .unwrap()
            .is_none()
    );
}

fn days(n: i64) -> chrono::DateTime<chrono::Utc> {
    ts() + chrono::Duration::days(n)
}

#[tokio::test]
async fn pack_keeps_contested_claims_and_one_claim_per_subject_predicate() {
    // Room for 12 claims; twenty newer, better believed claims about one depot would fill it.
    let t = setup_with(PackConfig {
        max_claims: 12,
        ..PackConfig::default()
    })
    .await;
    let s = t.tenant_scope();
    let depot = t.node("Depot", "North depot", &[s]).await;
    for k in 0..20 {
        t.claim_at(
            depot,
            "delivery",
            &format!("North depot delivery note {k}"),
            0.95,
            days(300 + k),
            s,
        )
        .await;
    }
    let mut strongest = Vec::new();
    for (i, name) in ["Acme", "Bolt", "Cress", "Dune"].iter().enumerate() {
        let c = t.node("Customer", name, &[s]).await;
        // Oldest and least believed of everything in the tenant.
        let terms = t
            .claim_at(
                c,
                "payment_terms",
                &format!("{name} pays net 30"),
                0.55,
                days(i as i64),
                s,
            )
            .await;
        let renewal = t
            .claim_at(
                c,
                "renewal",
                &format!("{name} renews every March"),
                0.5,
                days(i as i64),
                s,
            )
            .await;
        strongest.push((name, terms, renewal));
    }
    // The oldest customer's terms are disputed: both sides carry a lowered belief.
    let acme = t.node("Customer", "Acme again", &[s]).await;
    let a = t
        .claim_at(
            acme,
            "payment_terms",
            "Acme again pays net 30",
            0.3,
            days(0),
            s,
        )
        .await;
    let b = t
        .claim_at(
            acme,
            "payment_terms",
            "Acme again pays net 60",
            0.3,
            days(0),
            s,
        )
        .await;
    t.conflict(&[a, b], "terms disagree", &[], &[s], ConflictStatus::Open)
        .await;

    let key = t.key(s, PackTarget::Tenant, &[]);
    let picked: Vec<ClaimId> = t
        .builder
        .select_claims(&t.sys(), &Ref::Commit(t.head().await), &key)
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.value.id)
        .collect();
    assert_eq!(picked.len(), 12);
    for (name, terms, renewal) in &strongest {
        assert!(picked.contains(terms), "{name} terms missing");
        assert!(picked.contains(renewal), "{name} renewal missing");
    }
    // The disputed terms, the lowest believed claims in the tenant, are still represented
    // (the next test covers how both sides rank).
    assert!(picked.contains(&a) || picked.contains(&b));
}

#[tokio::test]
async fn a_contested_claim_is_ranked_by_belief_before_the_conflict_penalty() {
    let t = setup_with(PackConfig {
        max_claims: 3,
        ..PackConfig::default()
    })
    .await;
    let s = t.tenant_scope();
    let n = t.node("Customer", "Acme", &[s]).await;
    for k in 0..4 {
        t.claim_at(
            n,
            "p",
            &format!("Acme plain fact {k}"),
            0.6,
            days(10 + k),
            s,
        )
        .await;
    }
    let a = t
        .claim_at(n, "p", "Acme says net 30", 0.4, days(0), s)
        .await;
    let b = t
        .claim_at(n, "p", "Acme says net 60", 0.4, days(0), s)
        .await;
    t.conflict(&[a, b], "disagree", &[], &[s], ConflictStatus::Open)
        .await;
    let key = t.key(s, PackTarget::Node(n), &[]);
    let picked: Vec<ClaimId> = t
        .builder
        .select_claims(&t.sys(), &Ref::Commit(t.head().await), &key)
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.value.id)
        .collect();
    assert_eq!(picked.len(), 3);
    assert!(picked.contains(&a) && picked.contains(&b), "{picked:?}");
}

// ---- concurrent summaries (spec 0057) ----

mod concurrent {
    use super::*;
    use async_trait::async_trait;
    use ko_models::{ChatModel, ChatRequest, ChatResponse, ModelError, ProviderInfo, Usage};
    use ko_packs::MAX_CONCURRENT_SUMMARIES;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Echoes the prompt as the summary, except for the whole organisation (a schema
    /// violation, which the builder skips). Each
    /// call yields to the executor several times while in flight, so calls overlap whenever
    /// the builder allows it. No clock is involved.
    #[derive(Default)]
    struct Tracking {
        in_flight: AtomicUsize,
        peak: AtomicUsize,
    }

    #[async_trait]
    impl ChatModel for Tracking {
        fn info(&self) -> ProviderInfo {
            ProviderInfo {
                name: "tracking".into(),
                model: "tracking".into(),
                self_hosted: true,
                covered_by_agreement: false,
            }
        }

        async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError> {
            let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(now, Ordering::SeqCst);
            for _ in 0..5 {
                tokio::task::yield_now().await;
            }
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            let prompt = request.messages[0].content.clone();
            if prompt.contains("the whole organisation") {
                return Ok(ChatResponse {
                    text: String::new(),
                    json: Some(serde_json::json!({})),
                    usage: Usage::default(),
                    model: "tracking".into(),
                });
            }
            Ok(ChatResponse {
                text: String::new(),
                json: Some(serde_json::json!({ "summary": prompt })),
                usage: Usage::default(),
                model: "tracking".into(),
            })
        }
    }

    /// A world with six clearance profiles (the empty one, `confidential` and four roles),
    /// one claim visible to all: 3 targets x 6 profiles = 18 stale packs.
    async fn world(model: Arc<dyn ChatModel>) -> (T, ko_store::Commit) {
        let mut t = setup().await;
        t.builder = PackBuilder::new(t.graph.clone(), model, PackConfig::default());
        for (i, label) in ["a", "b", "c", "d"].iter().enumerate() {
            t.role(&format!("r{i}"), &[label]).await;
        }
        let s = t.tenant_scope();
        let n = t.node("Team", "Alpha", &[s]).await;
        let (_, commit) = t.claim(n, "Alpha ships weekly", 0.9, &[], &[s]).await;
        (t, commit)
    }

    /// What a pack list means for comparing two worlds: the summaries in output order.
    fn summaries(packs: &[Pack]) -> Vec<String> {
        packs.iter().map(|p| p.summary.clone()).collect()
    }

    #[tokio::test]
    async fn summaries_overlap_but_never_exceed_the_limit() {
        let tracking = Arc::new(Tracking::default());
        let (t, commit) = world(tracking.clone()).await;
        t.builder.refresh(&t.sys(), &commit, ts()).await.unwrap();
        let peak = tracking.peak.load(Ordering::SeqCst);
        assert!(peak > 1, "calls never overlapped: peak {peak}");
        assert!(peak <= MAX_CONCURRENT_SUMMARIES, "peak {peak}");
        assert_eq!(peak, MAX_CONCURRENT_SUMMARIES);
        assert_eq!(tracking.in_flight.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn refresh_equals_building_one_after_the_other() {
        // One world through `refresh`; another through a plain loop of `build_or_skip` in
        // the order `stale_after` gives. A failing summary sits in the middle (the whole
        // organisation pack, whose prompt is the only one that says so).
        let (t1, commit1) = world(Arc::new(Tracking::default())).await;
        let packs1 = t1.builder.refresh(&t1.sys(), &commit1, ts()).await.unwrap();

        let (t2, commit2) = world(Arc::new(Tracking::default())).await;
        let mut packs2 = Vec::new();
        for key in t2.builder.stale_after(&t2.sys(), &commit2).await.unwrap() {
            if let Some(p) = t2
                .builder
                .build_or_skip(&t2.sys(), &key, ts())
                .await
                .unwrap()
            {
                packs2.push(p);
            }
        }
        // 18 stale keys, the six whole-organisation packs failed softly.
        assert_eq!(packs1.len(), 12);
        assert_eq!(summaries(&packs1), summaries(&packs2));
        let stored = |t: &T| {
            let view = futures::executor::block_on(t.graph.view(&t.sys(), &Ref::main())).unwrap();
            let mut v: Vec<(String, usize)> = futures::executor::block_on(view.records::<Pack>())
                .unwrap()
                .into_iter()
                .map(|r| (r.value.summary.clone(), r.value.citations.len()))
                .collect();
            v.sort();
            v
        };
        assert_eq!(stored(&t1), stored(&t2));
    }

    #[tokio::test]
    async fn a_hard_model_error_is_still_skipped_per_pack_and_the_rest_are_written() {
        // Every third call fails with a status error: those packs are skipped, no more.
        use ko_models::MockChat;
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let model = Arc::new(MockChat::new().with_handler(move |_| {
            if seen.fetch_add(1, Ordering::SeqCst).is_multiple_of(3) {
                return Err(ModelError::Status {
                    status: 502,
                    body: String::new(),
                });
            }
            Ok(ChatResponse {
                text: String::new(),
                json: Some(serde_json::json!({ "summary": "ok" })),
                usage: Usage::default(),
                model: "mock".into(),
            })
        }));
        let (t, commit) = world(model).await;
        let packs = t.builder.refresh(&t.sys(), &commit, ts()).await.unwrap();
        assert_eq!(packs.len(), 12);
    }
}

/// Replies a small model wrote for a summary (spec 0060): the schema echoed with the text one
/// level down, a bare string, the right shape, and nothing usable.
#[tokio::test]
async fn a_summary_in_the_shape_the_model_chose_is_read_without_asking_again() {
    use ko_models::{ChatResponse, MockChat, Usage};

    let replies = [
        serde_json::json!({
            "type": "object",
            "properties": { "summary": "Alpha renews in May [1]." }
        }),
        serde_json::json!("Alpha renews in May [1]."),
        serde_json::json!({ "summary": "  Alpha renews in May [1].  " }),
    ];
    for reply in replies {
        let t = setup().await;
        let s = t.tenant_scope();
        let n = t.node("Team", "Alpha", &[s]).await;
        t.claim(n, "Alpha renews in May.", 0.9, &[], &[s]).await;
        let model = Arc::new(MockChat::new().with_handler(move |_| {
            Ok(ChatResponse {
                text: String::new(),
                json: Some(reply.clone()),
                usage: Usage::default(),
                model: "mock".into(),
            })
        }));
        let builder = PackBuilder::new(t.graph.clone(), model.clone(), PackConfig::default());
        let key = t.key(s, PackTarget::Node(n), &[]);
        let pack = builder.build(&t.sys(), &key, ts()).await.unwrap().unwrap();
        assert_eq!(pack.summary, "Alpha renews in May [1].");
        assert_eq!(model.requests().len(), 1, "no second ask");
    }
}

#[tokio::test]
async fn a_summary_request_has_no_required_list_for_the_model_layer_to_retry_on() {
    let t = setup().await;
    let s = t.tenant_scope();
    let n = t.node("Team", "Alpha", &[s]).await;
    t.claim(n, "Alpha renews in May.", 0.9, &[], &[s]).await;
    let key = t.key(s, PackTarget::Node(n), &[]);
    t.builder.build(&t.sys(), &key, ts()).await.unwrap();
    let request = t.model.requests().remove(0);
    let schema = request.json_schema.unwrap();
    assert!(schema.get("required").is_none());
    assert!(schema["properties"]["summary"].is_object());
    assert!(request.system.unwrap().contains("{\"summary\""));
}

#[tokio::test]
async fn an_empty_summary_is_asked_for_once_more_and_then_the_pack_is_skipped() {
    use ko_models::{ChatResponse, MockChat, Usage};
    let t = setup().await;
    let s = t.tenant_scope();
    let n = t.node("Team", "Alpha", &[s]).await;
    t.claim(n, "Alpha renews in May.", 0.9, &[], &[s]).await;
    let model = Arc::new(MockChat::new().with_handler(|_| {
        Ok(ChatResponse {
            text: String::new(),
            json: Some(serde_json::json!({ "summary": "   " })),
            usage: Usage::default(),
            model: "mock".into(),
        })
    }));
    let builder = PackBuilder::new(t.graph.clone(), model.clone(), PackConfig::default());
    let key = t.key(s, PackTarget::Node(n), &[]);
    assert!(
        builder
            .build_or_skip(&t.sys(), &key, ts())
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(model.requests().len(), 2);
    assert!(model.requests()[1].messages.len() == 2);
}
