//! SCRATCH (spec 0160 experiments): seeds a load-shaped tenant into the public schema of the
//! database in KO_W160_URL. Ignored; removed before the report.
#![allow(clippy::unwrap_used)]
mod common;
use ko_kernel::{BranchName, LabelSet, Node, NodeId, TenantId, TypeName};
use ko_store::ChangeSet;
use ko_store::Store;
use serde_json::{Value, json};
use common::{ctx, meta};

fn node(ty: &str, props: Vec<(&str, Value)>) -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new(ty),
        props: props.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn seed() {
    let url = std::env::var("KO_W160_URL").unwrap();
    let s = ko_store_pg::PgStore::connect(&url).await.unwrap();
    s.migrate().await.unwrap();
    let c = ctx(TenantId::new());
    s.create_graph(&c, meta(0)).await.unwrap();
    println!("TENANT {}", c.tenant().as_uuid());
    let mut t = 1i64;
    let mut cs = ChangeSet::new();
    let mut flush = |cs: &mut ChangeSet, force: bool, s: &ko_store_pg::PgStore| {
        let _ = (force, s);
        std::mem::replace(cs, ChangeSet::new())
    };
    let mut claim_ids: Vec<NodeId> = Vec::new();
    let mut batches = Vec::new();
    for k in 0..10_000usize {
        cs.put_node(node("Source", vec![("title", json!(format!("source {k} recorded team")))]));
        if cs.changes.len() >= 1000 { batches.push(flush(&mut cs, false, &s)); }
    }
    let mut ids_subject: Vec<(NodeId, usize)> = Vec::new();
    for k in 0..11_000usize {
        let subj = k % 220;
        let n = node("Claim", vec![
            ("subject", json!(format!("subject-{subj}"))),
            ("predicate", json!("is")),
            ("object", if k % 2 == 0 { json!({"node": format!("subject-{}", (k * 7) % 220)}) } else { json!({"value": format!("v{k}")}) }),
            ("statement", json!(format!("claim statement number {k} recorded"))),
        ]);
        claim_ids.push(n.id);
        ids_subject.push((n.id, subj));
        cs.put_node(n);
        if cs.changes.len() >= 1000 { batches.push(flush(&mut cs, false, &s)); }
    }
    for k in 0..18usize {
        cs.put_node(node("Claim", vec![("subject", json!("subject-0")), ("object", json!({"value": format!("x{k}")})), ("statement", json!(format!("extra {k}")))]));
    }
    for k in 0..500usize {
        cs.put_node(node("Conflict", vec![("claims", json!([claim_ids[k].as_uuid().to_string(), claim_ids[k + 1].as_uuid().to_string()])), ("note", json!("c"))]));
    }
    for k in 0..2_000usize {
        cs.put_node(node("Pack", vec![("target", json!(format!("target-{}", k % 400))), ("body", json!(format!("pack {k}")))]));
        if cs.changes.len() >= 1000 { batches.push(flush(&mut cs, false, &s)); }
    }
    // other types naming a claim's subject (few)
    for k in 0..200usize {
        cs.put_node(node("Belief", vec![("subject", json!(format!("subject-{}", k % 220))), ("text", json!("b"))]));
    }
    // wide shape: a person named by many other types, 30 Memory nodes
    for k in 0..6_000usize {
        cs.put_node(node(if k % 2 == 0 { "Turn" } else { "Thread" }, vec![("person", json!("person-1")), ("text", json!(format!("turn {k}")))]));
        if cs.changes.len() >= 1000 { batches.push(flush(&mut cs, false, &s)); }
    }
    for k in 0..30usize {
        cs.put_node(node("Memory", vec![("person", json!("person-1")), ("text", json!(format!("memory {k}")))]));
    }
    // filler
    for k in 0..20_000usize {
        cs.put_node(node("Entity", vec![("name", json!(format!("entity {k}"))), ("kind", json!("thing"))]));
        if cs.changes.len() >= 1000 { batches.push(flush(&mut cs, false, &s)); }
    }
    batches.push(flush(&mut cs, true, &s));
    for b in batches {
        t += 1;
        if b.is_empty() { continue; }
        s.commit(&c, &BranchName::main(), None, b, meta(t)).await.unwrap();
    }
    // history: a second version of 2,000 claims
    let mut cs = ChangeSet::new();
    for (id, subj) in ids_subject.iter().take(2000) {
        let mut n = node("Claim", vec![("subject", json!(format!("subject-{subj}"))), ("object", json!({"value": "again"})), ("statement", json!("revised"))]);
        n.id = *id;
        cs.put_node(n);
    }
    s.commit(&c, &BranchName::main(), None, cs, meta(t + 1)).await.unwrap();
    println!("DONE");
}

#[test]
#[ignore]
fn dump() {
    let t = uuid::Uuid::parse_str(&std::env::var("KO_W160_TENANT").unwrap()).unwrap();
    std::fs::write(
        std::env::var("KO_W160_OUT").unwrap(),
        ko_store_pg::statement_text("by_prop", t).unwrap(),
    )
    .unwrap();
}
