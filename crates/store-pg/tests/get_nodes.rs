//! `get_nodes` on Postgres (spec 0148): many ids in one statement, and the same answer as
//! `get_node` at every ref, also after a purge. Skipped without `KO_TEST_DATABASE_URL`.
//!
//! Statements are counted at the wire: the store's pool connects through a small TCP relay that
//! counts the client's `Execute` and simple-`Query` protocol messages (one per statement run,
//! whether or not the statement was prepared before, so the count does not depend on the
//! statement cache). The relay is deterministic: it counts what the store sent, not what the
//! server's statistics report some time later.
#![allow(clippy::unwrap_used)]

mod common;

use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use ko_kernel::{BranchName, LabelSet, Node, NodeId, TenantCtx, TenantId, TypeName};
use ko_store::{ChangeSet, MemoryStore, Purge, Ref, Replacement, Store};
use ko_store_pg::PgStore;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions, PgSslMode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use common::{TestDb, ctx, meta};

/// Relays connections to `target`, counting statements the client runs. Returns the relay's
/// port and the counter.
async fn relay(target: (String, u16)) -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let count = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&count);
    tokio::spawn(async move {
        loop {
            let Ok((client, _)) = listener.accept().await else {
                return;
            };
            let Ok(server) = TcpStream::connect((target.0.as_str(), target.1)).await else {
                return;
            };
            let (mut cr, mut cw) = client.into_split();
            let (mut sr, mut sw) = server.into_split();
            let counter = Arc::clone(&counter);
            tokio::spawn(async move {
                // Client to server: the startup message has no tag byte; every later message is
                // a tag byte and a 4-byte length (which counts itself).
                let mut head = [0u8; 4];
                if cr.read_exact(&mut head).await.is_err() {
                    return;
                }
                let len = u32::from_be_bytes(head) as usize;
                let mut rest = vec![0u8; len.saturating_sub(4)];
                if cr.read_exact(&mut rest).await.is_err() {
                    return;
                }
                let _ = sw.write_all(&head).await;
                let _ = sw.write_all(&rest).await;
                loop {
                    let mut tag = [0u8; 1];
                    if cr.read_exact(&mut tag).await.is_err() {
                        return;
                    }
                    let mut lenb = [0u8; 4];
                    if cr.read_exact(&mut lenb).await.is_err() {
                        return;
                    }
                    let n = u32::from_be_bytes(lenb) as usize;
                    let mut body = vec![0u8; n.saturating_sub(4)];
                    if cr.read_exact(&mut body).await.is_err() {
                        return;
                    }
                    if tag[0] == b'E' || tag[0] == b'Q' {
                        counter.fetch_add(1, Ordering::SeqCst);
                    }
                    if sw.write_all(&tag).await.is_err()
                        || sw.write_all(&lenb).await.is_err()
                        || sw.write_all(&body).await.is_err()
                    {
                        return;
                    }
                }
            });
            tokio::spawn(async move {
                let _ = tokio::io::copy(&mut sr, &mut cw).await;
            });
        }
    });
    (port, count)
}

/// A migrated store on `db`'s schema whose connections go through a counting relay.
async fn counted_store(db: &TestDb) -> (PgStore, Arc<AtomicUsize>) {
    let opts = PgConnectOptions::from_str(&db.url).unwrap();
    let target = (opts.get_host().to_owned(), opts.get_port());
    let (port, count) = relay(target).await;
    let via = opts
        .host("127.0.0.1")
        .port(port)
        .ssl_mode(PgSslMode::Disable)
        .options([("search_path", db.schema.as_str())]);
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(via)
        .await
        .unwrap();
    (PgStore::from_pool(pool), count)
}

fn node(ty: &str, text: &str) -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new(ty),
        props: [("t".to_owned(), json!(text))].into_iter().collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

async fn put(s: &dyn Store, c: &TenantCtx, branch: &str, i: i64, nodes: &[&Node], del: &[NodeId]) {
    let mut cs = ChangeSet::new();
    for n in nodes {
        cs.put_node((*n).clone());
    }
    for d in del {
        cs.delete_node(*d);
    }
    s.commit(c, &BranchName::new(branch).unwrap(), None, cs, meta(i))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_statement_for_many_ids() {
    let Some(db) = common::test_db("one_statement_for_many_ids").await else {
        return;
    };
    // Migrate and seed on the plain pool; read through the counting relay.
    let plain = db.store().await;
    let (s, count) = counted_store(&db).await;
    let c = ctx(TenantId::new());
    plain.create_graph(&c, meta(0)).await.unwrap();
    let nodes: Vec<Node> = (0..1_000)
        .map(|k| node("Doc", &format!("doc {k}")))
        .collect();
    let mut cs = ChangeSet::new();
    for n in &nodes {
        cs.put_node(n.clone());
    }
    let head = plain
        .commit(&c, &BranchName::main(), None, cs, meta(1))
        .await
        .unwrap();
    let ids: Vec<NodeId> = nodes.iter().map(|n| n.id).collect();
    let statements = |before: usize| count.load(Ordering::SeqCst) - before;

    // At a commit: after one warm-up the lineage is cached, so one call is one statement, for
    // 1 id or 1,000.
    let at = Ref::Commit(head.id.clone());
    s.get_nodes(&c, &at, &ids[..1]).await.unwrap();
    for n in [1usize, 1_000] {
        let before = count.load(Ordering::SeqCst);
        let got = s.get_nodes(&c, &at, &ids[..n]).await.unwrap();
        assert_eq!(got.len(), n);
        assert!(got.iter().all(Option::is_some));
        assert_eq!(statements(before), 1, "{n} ids at a commit");
    }
    // An empty list asks nothing.
    let before = count.load(Ordering::SeqCst);
    assert!(s.get_nodes(&c, &at, &[]).await.unwrap().is_empty());
    assert_eq!(statements(before), 0);

    // At a branch the ref is resolved first (the same lookup `get_node` makes): the cost is that
    // lookup plus one statement, and does not grow with the ids.
    let main = Ref::main();
    let before = count.load(Ordering::SeqCst);
    s.lineage(&c, &main).await.unwrap();
    let lookup = statements(before);
    for n in [1usize, 1_000] {
        let before = count.load(Ordering::SeqCst);
        s.get_nodes(&c, &main, &ids[..n]).await.unwrap();
        assert_eq!(statements(before), lookup + 1, "{n} ids at a branch");
    }

    // The loop it replaces: one statement per id at least.
    let before = count.load(Ordering::SeqCst);
    for id in &ids[..100] {
        s.get_node(&c, &at, *id).await.unwrap();
    }
    assert!(statements(before) >= 100);

    drop(s);
    db.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn agrees_with_get_node_at_every_ref_and_after_a_purge() {
    let Some(db) = common::test_db("agrees_with_get_node_at_every_ref").await else {
        return;
    };
    let s = db.store().await;
    let mem = MemoryStore::new();
    let c = ctx(TenantId::new());
    s.create_graph(&c, meta(0)).await.unwrap();
    mem.create_graph(&c, meta(0)).await.unwrap();

    let a = node("Doc", "secret a");
    let b = node("Doc", "b one");
    let d = node("Note", "d one");
    let e = node("Doc", "e one");
    let mut refs = Vec::new();
    for st in [&s as &dyn Store, &mem as &dyn Store] {
        put(st, &c, "main", 1, &[&a, &b, &d], &[]).await;
    }
    let mut b2 = b.clone();
    b2.props.insert("t".into(), json!("b two"));
    let mut d2 = d.clone();
    d2.ty = TypeName::new("Doc"); // a type change
    for st in [&s as &dyn Store, &mem as &dyn Store] {
        put(st, &c, "main", 2, &[&b2, &d2], &[a.id]).await;
        st.create_branch(&c, &BranchName::new("side").unwrap(), &Ref::main())
            .await
            .unwrap();
        put(st, &c, "side", 3, &[&e], &[b.id]).await;
        put(st, &c, "main", 4, &[&a], &[]).await; // a comes back
    }
    for st in [&s as &dyn Store, &mem as &dyn Store] {
        let log = st.log(&c, &Ref::main(), 10).await.unwrap();
        refs.push(log);
    }
    let mut ats = vec![Ref::main(), Ref::Branch(BranchName::new("side").unwrap())];
    for commit in &refs[0] {
        ats.push(Ref::Commit(commit.id.clone()));
    }
    let side_log = s
        .log(&c, &Ref::Branch(BranchName::new("side").unwrap()), 10)
        .await
        .unwrap();
    for commit in &side_log {
        ats.push(Ref::Commit(commit.id.clone()));
    }
    // Ids: every node, one that never existed, a duplicate, another tenant's (none here).
    let missing = NodeId::new();
    let ids = [a.id, b.id, missing, d.id, e.id, b.id, a.id];

    let check = |tag: &'static str| {
        let (s, c, ats) = (&s, &c, &ats);
        async move {
            for at in ats {
                let many = s.get_nodes(c, at, &ids).await.unwrap();
                assert_eq!(many.len(), ids.len());
                for (i, id) in ids.iter().enumerate() {
                    let one = s.get_node(c, at, *id).await.unwrap();
                    assert_eq!(many[i], one, "{tag}: id #{i} at {at:?}");
                }
            }
        }
    };
    check("before the purge").await;
    // The in-memory store agrees at the refs that mean the same (branch heads).
    for at in [Ref::main(), Ref::Branch(BranchName::new("side").unwrap())] {
        assert_eq!(
            s.get_nodes(&c, &at, &ids).await.unwrap(),
            mem.get_nodes(&c, &at, &ids).await.unwrap(),
            "memory store at {at:?}"
        );
    }

    // A purge: the oldest text of `a` is replaced in the older versions.
    let keep = refs[0][0].id.clone();
    let mut purge = Purge::new(keep);
    purge.nodes.insert(
        a.id,
        Replacement::Props([("t".to_owned(), json!("[erased]"))].into_iter().collect()),
    );
    common::purge_history(&s, &c, &purge).await.unwrap();
    check("after the purge").await;
    let after = s.get_nodes(&c, &Ref::main(), &[a.id]).await.unwrap();
    assert!(after[0].is_some());

    // A list longer than one chunk (5,000) is read in chunks, in order.
    let mut long: Vec<NodeId> = (0..5_100).map(|_| NodeId::new()).collect();
    long[0] = a.id;
    long[5_050] = b.id;
    long.push(d.id);
    let many = s.get_nodes(&c, &Ref::main(), &long).await.unwrap();
    assert_eq!(many.len(), long.len());
    assert_eq!(many[0].as_ref().map(|n| n.id), Some(a.id));
    assert_eq!(many[5_050].as_ref().map(|n| n.id), Some(b.id));
    assert_eq!(many[5_100].as_ref().map(|n| n.id), Some(d.id));
    assert_eq!(many.iter().flatten().count(), 3);

    db.cleanup().await;
}
