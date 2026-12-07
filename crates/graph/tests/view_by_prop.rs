//! Spec 0139: the by-property reads of a `View` give what `nodes_of_type` filtered by hand gives,
//! to every principal, and never a node the principal may not read.

#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use ko_graph::{ROLE_LEAD, ROLE_MEMBER, View};
use ko_kernel::*;
use serde_json::{Value, json};

/// A Doc with a top-level `kind`, an array `tags` and a nested `meta.owner`.
fn shaped(
    title: &str,
    kind: &str,
    tags: &[&str],
    owner: &str,
    labels: &[&str],
    scopes: &[ScopeId],
) -> Node {
    let mut n = doc(title, labels, scopes);
    n.props.insert("kind".into(), json!(kind));
    n.props.insert("tags".into(), json!(tags));
    n.props.insert("meta".into(), json!({ "owner": owner }));
    n
}

async fn put(e: &Env, ctx: &TenantCtx, nodes: Vec<Node>) {
    let mut tx = e.graph.tx(ctx, &BranchName::main()).await.unwrap();
    for n in nodes {
        tx.put_node(n).unwrap();
    }
    tx.commit_at(Cause::Human, "docs", Vec::new(), ts())
        .await
        .unwrap();
}

fn ids(nodes: &[ko_policy::Authorized<Node>]) -> Vec<NodeId> {
    nodes.iter().map(|n| n.id).collect()
}

/// What a caller did before: list the type through the view, keep the nodes whose stored
/// property matches.
async fn old_way(v: &View, key: &str, value: &Value) -> Vec<NodeId> {
    let mut out: Vec<NodeId> = v
        .nodes_of_type(&TypeName::new("Doc"))
        .await
        .unwrap()
        .iter()
        .filter(|n| match n.props.get(key) {
            Some(Value::Array(a)) => a.contains(value),
            Some(x) => x == value,
            None => false,
        })
        .map(|n| n.id)
        .collect();
    out.sort();
    out
}

struct Fixture {
    e: Env,
    mia: PersonId,
    lee: PersonId,
    open: NodeId,
    secret: NodeId,
    diary: NodeId,
}

async fn fixture() -> Fixture {
    let e = env().await;
    let lee = e.add("Lee", Some(e.admin), &[ROLE_LEAD]).await;
    let mia = e.add("Mia", Some(lee), &[ROLE_MEMBER]).await;
    let v = e.graph.view(&e.ctx(mia), &main_ref()).await.unwrap();
    let private = v.scope_for(&ScopeKind::PersonPrivate(mia)).unwrap();
    let (open, secret, diary) = (
        shaped("open", "memo", &["a", "b"], "ann", &[], &[]),
        shaped("secret", "memo", &["a"], "ann", &["confidential"], &[]),
        shaped("diary", "memo", &["b"], "ann", &[], &[private]),
    );
    let ids = (open.id, secret.id, diary.id);
    let other = shaped("other", "note", &["c"], "bob", &[], &[]);
    let also = shaped("also", "memo", &["a"], "bob", &[], &[]);
    put(&e, &e.system_ctx(), vec![open, secret, diary, other, also]).await;
    Fixture {
        e,
        mia,
        lee,
        open: ids.0,
        secret: ids.1,
        diary: ids.2,
    }
}

#[tokio::test]
async fn by_prop_equals_the_listing_filtered_by_hand_for_each_principal() {
    let f = fixture().await;
    let ty = TypeName::new("Doc");
    for who in [f.mia, f.lee, f.e.admin] {
        let v = f.e.graph.view(&f.e.ctx(who), &main_ref()).await.unwrap();
        for (key, value) in [
            ("kind", json!("memo")),
            ("kind", json!("note")),
            ("kind", json!("absent")),
            ("tags", json!("a")), // an array property: contains
            ("tags", json!("b")),
        ] {
            let got = v.nodes_by_prop(&ty, key, &value).await.unwrap();
            let want = old_way(&v, key, &value).await;
            assert_eq!(ids(&got), want, "{who} {key}={value}");
        }
        // The nested read agrees with a hand-filtered listing as well.
        let got = v
            .nodes_by_prop_path(&ty, &["meta", "owner"], &json!("ann"))
            .await
            .unwrap();
        let mut want: Vec<NodeId> = v
            .nodes_of_type(&ty)
            .await
            .unwrap()
            .iter()
            .filter(|n| n.props.get("meta").and_then(|m| m.get("owner")) == Some(&json!("ann")))
            .map(|n| n.id)
            .collect();
        want.sort();
        assert_eq!(ids(&got), want, "{who} meta.owner");
    }
}

#[tokio::test]
async fn a_principal_who_may_not_read_a_node_does_not_get_it_by_property() {
    let f = fixture().await;
    let ty = TypeName::new("Doc");
    let memo = json!("memo");

    // Mia: not the confidential one (no clearance); her own private diary, yes.
    let mv = f.e.graph.view(&f.e.ctx(f.mia), &main_ref()).await.unwrap();
    let got = ids(&mv.nodes_by_prop(&ty, "kind", &memo).await.unwrap());
    assert!(got.contains(&f.open));
    assert!(got.contains(&f.diary));
    assert!(
        !got.contains(&f.secret),
        "a node she may not read is missing"
    );
    let by_tag = ids(&mv.nodes_by_prop(&ty, "tags", &json!("a")).await.unwrap());
    assert!(!by_tag.contains(&f.secret));
    let by_path = ids(&mv
        .nodes_by_prop_path(&ty, &["meta", "owner"], &json!("ann"))
        .await
        .unwrap());
    assert!(!by_path.contains(&f.secret));

    // Lee (a lead, cleared for confidential, not Mia's private scope): the secret, not the diary.
    let lv = f.e.graph.view(&f.e.ctx(f.lee), &main_ref()).await.unwrap();
    let got = ids(&lv.nodes_by_prop(&ty, "kind", &memo).await.unwrap());
    assert!(got.contains(&f.secret));
    assert!(!got.contains(&f.diary), "Mia's private diary is hers alone");

    // The set of ids is the same as what `node` says, node by node: no existence leak either way.
    for id in [f.open, f.secret, f.diary] {
        let by_node = mv.node(id).await.unwrap().is_some();
        let by_prop = ids(&mv.nodes_by_prop(&ty, "kind", &memo).await.unwrap()).contains(&id);
        assert_eq!(by_node, by_prop);
    }
}

#[tokio::test]
async fn a_memo_is_per_view_and_never_widens_what_a_principal_reads() {
    let f = fixture().await;
    let ty = TypeName::new("Doc");
    // A lead's memoised view reads the secret...
    let lv =
        f.e.graph
            .view(&f.e.ctx(f.lee), &main_ref())
            .await
            .unwrap()
            .with_memo();
    assert!(lv.node(f.secret).await.unwrap().is_some());
    assert!(lv.node(f.secret).await.unwrap().is_some());
    assert!(ids(&lv.nodes_by_prop(&ty, "kind", &json!("memo")).await.unwrap()).contains(&f.secret));
    // ...and a member's view, memoised or not, made after it still does not.
    for memo in [false, true] {
        let mut mv = f.e.graph.view(&f.e.ctx(f.mia), &main_ref()).await.unwrap();
        if memo {
            mv = mv.with_memo();
        }
        assert!(mv.node(f.secret).await.unwrap().is_none());
        assert!(mv.node(f.secret).await.unwrap().is_none());
        let got = ids(&mv.nodes_by_prop(&ty, "kind", &json!("memo")).await.unwrap());
        assert!(!got.contains(&f.secret));
        assert!(mv.node(f.open).await.unwrap().is_some());
    }
}

#[tokio::test]
async fn a_non_scalar_value_is_refused_not_listed() {
    let f = fixture().await;
    let v = f.e.graph.view(&f.e.ctx(f.mia), &main_ref()).await.unwrap();
    let r = v
        .nodes_by_prop(&TypeName::new("Doc"), "kind", &json!({ "a": 1 }))
        .await;
    assert!(r.is_err());
}
