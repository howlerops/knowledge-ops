#![allow(dead_code, clippy::unwrap_used)]

use chrono::{DateTime, TimeZone, Utc};
use ko_kernel::*;
use ko_ontology::*;
use ko_store::*;

pub fn ts(secs: i64) -> DateTime<Utc> {
    Utc.timestamp_opt(1_700_000_000 + secs, 0).unwrap()
}

pub fn ctx() -> TenantCtx {
    TenantCtx::new(TenantId::new(), Region::new("us-east"), Actor::System)
}

pub fn meta(secs: i64) -> CommitMeta {
    CommitMeta {
        actor: Actor::System,
        cause: Cause::Human,
        message: format!("m{secs}"),
        derived_from: vec![],
        at: ts(secs),
    }
}

pub async fn setup() -> (MemoryStore, TenantCtx) {
    let store = MemoryStore::new();
    let ctx = ctx();
    store.create_graph(&ctx, meta(0)).await.unwrap();
    (store, ctx)
}

pub fn prop(name: &str, kind: PropKind, required: bool) -> PropDef {
    PropDef {
        name: name.to_owned(),
        kind,
        required,
        description: format!("{name} prop"),
    }
}

pub fn ty(name: &str, props: Vec<PropDef>) -> TypeDef {
    TypeDef {
        name: name.to_owned(),
        description: format!("{name} type"),
        props,
        serves_goals: vec![],
        half_life_days: None,
    }
}

pub fn rel(name: &str, from: &str, to: &str) -> RelationDef {
    RelationDef {
        name: name.to_owned(),
        from: from.to_owned(),
        to: to.to_owned(),
        description: String::new(),
    }
}

pub fn sample() -> Ontology {
    Ontology {
        types: vec![
            ty(
                "Customer",
                vec![
                    prop("name", PropKind::Text, true),
                    prop(
                        "tier",
                        PropKind::Enum(vec!["gold".into(), "silver".into()]),
                        false,
                    ),
                ],
            ),
            ty(
                "Project",
                vec![prop("owner", PropKind::Ref("Person".into()), false)],
            ),
        ],
        relations: vec![rel("works_for", "Person", "Customer")],
    }
}

pub fn node(ty: &str, props: &[(&str, serde_json::Value)]) -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new(ty),
        props: props
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

pub fn goal(title: &str) -> Goal {
    Goal {
        id: GoalId::new(),
        kind: GoalKind::Goal,
        title: title.to_owned(),
        description: format!("{title} description"),
        parent: None,
    }
}

/// Commit `ont` onto `branch`.
pub async fn write(
    store: &MemoryStore,
    ctx: &TenantCtx,
    branch: &BranchName,
    ont: &Ontology,
    t: i64,
) {
    let cs = changes_to(store, ctx, branch, ont).await.unwrap();
    store.commit(ctx, branch, None, cs, meta(t)).await.unwrap();
}
