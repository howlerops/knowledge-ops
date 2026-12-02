#![allow(clippy::unwrap_used)]
mod common;
use common::*;
use ko_kernel::*;
use ko_models::{MockChat, Purpose};
use ko_ontology::*;
use ko_store::*;
use serde_json::{Value, json};

fn main_ref() -> Ref {
    Ref::main()
}

fn br(n: &str) -> BranchName {
    BranchName::new(n).unwrap()
}

#[tokio::test]
async fn store_roundtrip_and_stable_ids() {
    let (store, ctx) = setup().await;
    assert_eq!(
        load(&store, &ctx, &main_ref()).await.unwrap(),
        Ontology::empty()
    );

    let o = sample();
    write(&store, &ctx, &BranchName::main(), &o, 1).await;
    assert_eq!(load(&store, &ctx, &main_ref()).await.unwrap(), o);

    let n = store
        .get_node(&ctx, &main_ref(), type_node_id("Customer"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n.ty.as_str(), ONTOLOGY_TYPE);
    assert_eq!(type_node_id("Customer"), type_node_id("Customer"));
    assert_ne!(type_node_id("Customer"), relation_node_id("Customer"));
    assert!(
        store
            .get_node(&ctx, &main_ref(), relation_node_id("works_for"))
            .await
            .unwrap()
            .is_some()
    );
    // Same ontology again produces no changes.
    assert!(
        changes_to(&store, &ctx, &BranchName::main(), &o)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn changes_to_adds_updates_removes() {
    let (store, ctx) = setup().await;
    let m = BranchName::main();
    write(&store, &ctx, &m, &sample(), 1).await;

    let mut next = sample();
    next.types[0].description = "updated".into(); // Customer updated
    next.types.remove(1); // Project removed
    next.types.push(ty("Zed", vec![])); // added
    next.relations.clear(); // relation removed
    let cs = changes_to(&store, &ctx, &m, &next).await.unwrap();
    let puts: Vec<NodeId> = cs
        .changes
        .iter()
        .filter_map(|c| {
            if let Change::PutNode(n) = c {
                Some(n.id)
            } else {
                None
            }
        })
        .collect();
    let dels: Vec<NodeId> = cs
        .changes
        .iter()
        .filter_map(|c| {
            if let Change::DeleteNode(id) = c {
                Some(*id)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(puts.len(), 2);
    assert!(puts.contains(&type_node_id("Customer")));
    assert!(puts.contains(&type_node_id("Zed")));
    assert_eq!(dels.len(), 2);
    assert!(dels.contains(&type_node_id("Project")));
    assert!(dels.contains(&relation_node_id("works_for")));

    store.commit(&ctx, &m, None, cs, meta(2)).await.unwrap();
    assert_eq!(
        load(&store, &ctx, &main_ref()).await.unwrap(),
        next.sorted()
    );
}

#[tokio::test]
async fn same_type_on_two_branches_merges() {
    let (store, ctx) = setup().await;
    let m = BranchName::main();
    write(&store, &ctx, &m, &sample(), 1).await;
    store
        .create_branch(&ctx, &br("a"), &main_ref())
        .await
        .unwrap();
    store
        .create_branch(&ctx, &br("b"), &main_ref())
        .await
        .unwrap();

    let mut a = sample();
    a.types[0].description = "from a".into();
    write(&store, &ctx, &br("a"), &a, 2).await;
    let mut b = sample();
    b.types[0].props.push(prop("extra", PropKind::Bool, false));
    b.types[0].serves_goals = vec![];
    b.types[0].half_life_days = Some(10.0);
    write(&store, &ctx, &br("b"), &b, 3).await;

    store.merge(&ctx, &br("a"), &m, &[], meta(4)).await.unwrap();
    let out = store.merge(&ctx, &br("b"), &m, &[], meta(5)).await.unwrap();
    assert!(matches!(out, MergeOutcome::Merged(_)), "{out:?}");
    let merged = load(&store, &ctx, &main_ref()).await.unwrap();
    let c = merged.type_def("Customer").unwrap();
    assert_eq!(c.description, "from a");
    assert_eq!(c.half_life_days, Some(10.0));
    assert!(c.props.iter().any(|p| p.name == "extra"));
    // One node per type, not duplicates.
    assert_eq!(merged.types.len(), 2);
}

fn reply(goal: GoalId) -> Value {
    json!({
        "types": [
            {"name": "Deal", "description": "A sale", "serves_goals": [goal.to_string(), GoalId::new().to_string(), "junk"],
             "props": [{"name": "stage", "kind": {"enum": ["open", "won"]}, "required": true, "description": "stage"},
                       {"name": "owner", "kind": {"ref": "Person"}, "required": false, "description": ""}],
             "half_life_days": 90.0},
            {"name": "Account", "description": "A customer", "serves_goals": [], "props": []}
        ],
        "relations": [{"name": "deal_for", "from": "Deal", "to": "Account", "description": "links"}],
        "rationale": "because"
    })
}

#[tokio::test]
async fn propose_writes_branch_not_main() {
    let (store, ctx) = setup().await;
    let main_head = store.resolve(&ctx, &main_ref()).await.unwrap();
    let g = goal("Grow sales");
    let model = MockChat::new();
    model.push_json(reply(g.id));
    let p = propose(
        &store,
        &model,
        &ctx,
        std::slice::from_ref(&g),
        "we sell things",
        "first",
        ts(10),
    )
    .await
    .unwrap();
    assert_eq!(p.branch.as_str(), "ontology/first");
    assert_eq!(p.rationale, "because");
    assert_eq!(
        p.ontology
            .types
            .iter()
            .map(|t| t.name.as_str())
            .collect::<Vec<_>>(),
        ["Account", "Deal"]
    );
    assert_eq!(
        p.ontology.type_def("Deal").unwrap().serves_goals,
        vec![g.id]
    );
    assert_eq!(p.diff, Ontology::empty().diff(&p.ontology));
    assert_eq!(
        p.commit.meta.cause,
        Cause::System {
            job: "ontology-proposal".into()
        }
    );
    assert_eq!(p.commit.meta.at, ts(10));

    // Main untouched; branch holds it.
    assert_eq!(store.resolve(&ctx, &main_ref()).await.unwrap(), main_head);
    assert_eq!(
        load(&store, &ctx, &main_ref()).await.unwrap(),
        Ontology::empty()
    );
    let on_branch = load(&store, &ctx, &Ref::Branch(p.branch.clone()))
        .await
        .unwrap();
    assert_eq!(on_branch, p.ontology);
    assert!(on_branch.check().is_ok());
}

#[tokio::test]
async fn propose_invalid_model_output_writes_nothing() {
    let (store, ctx) = setup().await;
    let model = MockChat::new();
    model.push_json(json!({
        "types": [{"name": "Person", "description": "", "serves_goals": [], "props": []}],
        "relations": [], "rationale": "x"
    }));
    let err = propose(&store, &model, &ctx, &[], "t", "bad", ts(1))
        .await
        .unwrap_err();
    match err {
        OntologyError::Invalid(issues) => {
            assert!(issues.contains(&OntologyIssue::ReservedName("Person".into())));
        }
        other => panic!("{other:?}"),
    }
    let names: Vec<String> = store
        .branches(&ctx)
        .await
        .unwrap()
        .into_iter()
        .map(|b| b.name.to_string())
        .collect();
    assert_eq!(names, vec!["main"]);
    assert_eq!(store.log(&ctx, &main_ref(), 10).await.unwrap().len(), 1);

    // Unparseable reply is a model error and also writes nothing.
    model.push_json(json!({"types": "nope"}));
    assert!(matches!(
        propose(&store, &model, &ctx, &[], "t", "bad", ts(1)).await,
        Err(OntologyError::Model(_))
    ));
    assert_eq!(store.branches(&ctx).await.unwrap().len(), 1);
}

#[tokio::test]
async fn propose_request_has_schema_purpose_and_goals() {
    let (store, ctx) = setup().await;
    let g = goal("Reduce churn");
    let model = MockChat::new();
    model.push_json(reply(g.id));
    propose(
        &store,
        &model,
        &ctx,
        std::slice::from_ref(&g),
        "TRANSCRIPT-MARKER",
        "req",
        ts(1),
    )
    .await
    .unwrap();
    let reqs = model.requests();
    assert_eq!(reqs.len(), 1);
    let r = &reqs[0];
    assert_eq!(r.purpose, Purpose::Ontology);
    let schema = r.json_schema.as_ref().unwrap();
    for k in ["types", "relations", "rationale"] {
        assert!(schema["properties"].get(k).is_some(), "{k}");
    }
    let system = r.system.as_ref().unwrap();
    for t in KERNEL_TYPES {
        assert!(system.contains(t), "{t}");
    }
    assert!(system.contains("PascalCase") && system.contains("snake_case"));
    let user = &r.messages[0].content;
    assert!(user.contains(&g.id.to_string()));
    assert!(user.contains("Reduce churn"));
    assert!(user.contains("TRANSCRIPT-MARKER"));
}

#[tokio::test]
async fn propose_extension_includes_current_ontology() {
    let (store, ctx) = setup().await;
    write(&store, &ctx, &BranchName::main(), &sample(), 1).await;
    let model = MockChat::new();
    let mut ext = json!({
        "types": [
            {"name": "Customer", "description": "Customer type", "serves_goals": [], "props": []},
            {"name": "Project", "description": "Project type", "serves_goals": [], "props": []},
            {"name": "Invoice", "description": "new", "serves_goals": [], "props": []}
        ],
        "relations": [{"name": "works_for", "from": "Person", "to": "Customer", "description": ""}],
        "rationale": "more"
    });
    model.push_json(ext.take());
    let p = propose_extension(&store, &model, &ctx, "EVIDENCE-MARKER", "ext", ts(5))
        .await
        .unwrap();
    let user = &model.requests()[0].messages[0].content;
    assert!(user.contains(&sample().describe()));
    assert!(user.contains("EVIDENCE-MARKER"));
    assert_eq!(model.requests()[0].purpose, Purpose::Ontology);
    assert!(
        p.diff
            .types
            .iter()
            .any(|c| matches!(c, TypeChange::Added(t) if t.name == "Invoice"))
    );
    assert_eq!(p.branch.as_str(), "ontology/ext");
    // Main is unchanged.
    assert_eq!(
        load(&store, &ctx, &main_ref()).await.unwrap(),
        sample().sorted()
    );
}

#[tokio::test]
async fn bad_slug_rejected() {
    let (store, ctx) = setup().await;
    let model = MockChat::new();
    for slug in ["", "Upper", "-lead", "has space", "a/b", &"x".repeat(64)] {
        assert!(
            matches!(
                propose(&store, &model, &ctx, &[], "t", slug, ts(1)).await,
                Err(OntologyError::BadSlug(_))
            ),
            "{slug}"
        );
        assert!(matches!(
            propose_extension(&store, &model, &ctx, "e", slug, ts(1)).await,
            Err(OntologyError::BadSlug(_))
        ));
    }
    assert!(model.requests().is_empty());
    assert_eq!(store.branches(&ctx).await.unwrap().len(), 1);
}
