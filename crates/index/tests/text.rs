#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ko_index::{
    CatchUp, IndexError, TantivyTextIndex, TextDoc, TextIndex, TextIndexer, text_doc_of,
    text_tokens,
};
use ko_kernel::*;
use ko_store::{ChangeSet, Commit, MemoryStore, Ref, Store};
use serde_json::json;

fn ts() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

fn meta() -> CommitMeta {
    CommitMeta {
        actor: Actor::System,
        cause: Cause::Human,
        message: "m".into(),
        derived_from: vec![],
        at: ts(),
    }
}

fn sys(tenant: TenantId) -> TenantCtx {
    TenantCtx::new(tenant, Region::new("us-east"), Actor::System)
}

fn doc(ty: &str, text: &str) -> TextDoc {
    TextDoc {
        id: NodeId::new(),
        ty: TypeName::new(ty),
        text: text.into(),
    }
}

fn ids(hits: &[(NodeId, f32)]) -> Vec<NodeId> {
    hits.iter().map(|h| h.0).collect()
}

async fn commit_all(ix: &dyn TextIndex, t: TenantId, name: &str) {
    ix.set_commit(t, CommitId::new(name)).await.unwrap();
}

#[tokio::test]
async fn rare_word_outranks_common_words() {
    let ix = TantivyTextIndex::in_memory();
    let t = TenantId::new();
    let rare = doc("Claim", "the team met at the depot zebrafish");
    let mut docs = vec![rare.clone()];
    for i in 0..30 {
        docs.push(doc(
            "Claim",
            &format!("the team met at the depot number{i}"),
        ));
    }
    ix.upsert(t, docs).await.unwrap();
    commit_all(&ix, t, "c1").await;
    let hits = ix
        .search(t, "The TEAM at the depot, zebrafish!", None, 5)
        .await
        .unwrap();
    assert_eq!(hits[0].0, rare.id);
    assert_eq!(hits.len(), 5);
    assert!(hits[0].1 > hits[1].1);
    // Best first.
    assert!(hits.windows(2).all(|w| w[0].1 >= w[1].1));
}

#[tokio::test]
async fn type_filter_ties_by_id_and_empty_query() {
    let ix = TantivyTextIndex::in_memory();
    let t = TenantId::new();
    let mut docs: Vec<TextDoc> = (0..6).map(|_| doc("Claim", "alpha beta")).collect();
    let src = doc("Source", "alpha beta");
    let other = doc("Person", "alpha beta");
    docs.push(src.clone());
    docs.push(other.clone());
    ix.upsert(t, docs.clone()).await.unwrap();
    commit_all(&ix, t, "c1").await;

    // All equal text: scores tie (same length), so the order is by id.
    let all = ix.search(t, "alpha", None, 50).await.unwrap();
    assert_eq!(all.len(), 8);
    let mut want: Vec<NodeId> = docs.iter().map(|d| d.id).collect();
    want.sort();
    assert_eq!(ids(&all), want);

    let claims = [TypeName::new("Claim")];
    let only = ix.search(t, "alpha", Some(&claims), 50).await.unwrap();
    assert_eq!(only.len(), 6);
    let both = [TypeName::new("Source"), TypeName::new("Person")];
    let two = ix.search(t, "alpha", Some(&both), 50).await.unwrap();
    let mut want = vec![src.id, other.id];
    want.sort();
    assert_eq!(ids(&two), want);
    assert!(
        ix.search(t, "alpha", Some(&[]), 50)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        ix.search(t, "alpha", Some(&[TypeName::new("Nope")]), 50)
            .await
            .unwrap()
            .is_empty()
    );

    // Limit.
    assert_eq!(ix.search(t, "alpha", None, 3).await.unwrap().len(), 3);
    assert!(ix.search(t, "alpha", None, 0).await.unwrap().is_empty());
    // Empty queries and queries without a word.
    for q in ["", "   ", "!!! ... ---", "unknownword"] {
        assert!(ix.search(t, q, None, 10).await.unwrap().is_empty(), "{q:?}");
    }
}

#[tokio::test]
async fn limit_cut_keeps_the_best_and_order_is_stable() {
    let ix = TantivyTextIndex::in_memory();
    let t = TenantId::new();
    let mut docs = Vec::new();
    // Longer documents score lower for the same single shared word.
    for n in 0..40 {
        let filler: Vec<String> = (0..n).map(|i| format!("f{n}x{i}")).collect();
        docs.push(doc("Claim", &format!("needle {}", filler.join(" "))));
    }
    ix.upsert(t, docs.clone()).await.unwrap();
    commit_all(&ix, t, "c1").await;
    let top = ix.search(t, "needle", None, 4).await.unwrap();
    let all = ix.search(t, "needle", None, 40).await.unwrap();
    assert_eq!(top, all[..4].to_vec());
    assert_eq!(top[0].0, docs[0].id);
}

#[tokio::test]
async fn replace_remove_and_visibility_after_set_commit() {
    let ix = TantivyTextIndex::in_memory();
    let t = TenantId::new();
    assert_eq!(ix.commit(t).await.unwrap(), None);
    let mut d = doc("Claim", "first words here");
    ix.upsert(t, vec![d.clone()]).await.unwrap();
    // Written but not committed: not visible, deterministically.
    assert!(ix.search(t, "first", None, 5).await.unwrap().is_empty());
    assert_eq!(ix.len(t).await.unwrap(), 0);
    assert_eq!(ix.commit(t).await.unwrap(), None);
    commit_all(&ix, t, "c1").await;
    assert_eq!(ix.commit(t).await.unwrap(), Some(CommitId::new("c1")));
    assert_eq!(ix.search(t, "first", None, 5).await.unwrap().len(), 1);

    // Replace: the old words go, the new ones come, only after set_commit.
    d.text = "second words here".into();
    ix.upsert(t, vec![d.clone()]).await.unwrap();
    assert_eq!(ix.search(t, "first", None, 5).await.unwrap().len(), 1);
    assert!(ix.search(t, "second", None, 5).await.unwrap().is_empty());
    commit_all(&ix, t, "c2").await;
    assert!(ix.search(t, "first", None, 5).await.unwrap().is_empty());
    assert_eq!(ix.search(t, "second", None, 5).await.unwrap().len(), 1);
    assert_eq!(ix.len(t).await.unwrap(), 1);

    // Same id twice in one batch: the last one wins.
    let mut a = d.clone();
    a.text = "third".into();
    let mut b = d.clone();
    b.text = "fourth".into();
    ix.upsert(t, vec![a, b]).await.unwrap();
    commit_all(&ix, t, "c3").await;
    assert!(ix.search(t, "third", None, 5).await.unwrap().is_empty());
    assert_eq!(ix.search(t, "fourth", None, 5).await.unwrap().len(), 1);
    assert_eq!(ix.len(t).await.unwrap(), 1);

    // Remove; unknown ids are ignored.
    ix.remove(t, &[d.id, NodeId::new()]).await.unwrap();
    commit_all(&ix, t, "c4").await;
    assert_eq!(ix.len(t).await.unwrap(), 0);
    assert!(ix.search(t, "fourth", None, 5).await.unwrap().is_empty());
}

#[tokio::test]
async fn tenants_are_isolated() {
    let ix = TantivyTextIndex::in_memory();
    let (a, b) = (TenantId::new(), TenantId::new());
    let da = doc("Claim", "shared secret wombat");
    let db = doc("Claim", "shared other quokka");
    ix.upsert(a, vec![da.clone()]).await.unwrap();
    ix.upsert(b, vec![db.clone()]).await.unwrap();
    commit_all(&ix, a, "ca").await;
    commit_all(&ix, b, "cb").await;
    assert_eq!(
        ids(&ix.search(a, "shared", None, 9).await.unwrap()),
        vec![da.id]
    );
    assert_eq!(
        ids(&ix.search(b, "shared", None, 9).await.unwrap()),
        vec![db.id]
    );
    assert!(ix.search(b, "wombat", None, 9).await.unwrap().is_empty());
    assert_eq!(ix.commit(a).await.unwrap(), Some(CommitId::new("ca")));
    assert_eq!(ix.commit(b).await.unwrap(), Some(CommitId::new("cb")));
    // Removing under the other tenant touches nothing; clearing one leaves the other.
    ix.remove(b, &[da.id]).await.unwrap();
    commit_all(&ix, b, "cb2").await;
    assert_eq!(ix.len(a).await.unwrap(), 1);
    ix.clear(a).await.unwrap();
    assert_eq!(ix.len(a).await.unwrap(), 0);
    assert_eq!(ix.commit(a).await.unwrap(), None);
    assert_eq!(ix.len(b).await.unwrap(), 1);
    // A cleared tenant is usable again.
    ix.upsert(a, vec![da.clone()]).await.unwrap();
    commit_all(&ix, a, "ca2").await;
    assert_eq!(ix.search(a, "wombat", None, 9).await.unwrap().len(), 1);
}

#[tokio::test]
async fn tenant_directories_are_separate_and_reopen_keeps_everything() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (TenantId::new(), TenantId::new());
    let da = doc("Claim", "persisted wombat");
    let db = doc("Source", "persisted quokka");
    {
        let ix = TantivyTextIndex::open(dir.path()).unwrap();
        ix.upsert(a, vec![da.clone()]).await.unwrap();
        ix.upsert(b, vec![db.clone()]).await.unwrap();
        commit_all(&ix, a, "ca").await;
        commit_all(&ix, b, "cb").await;
        // Written after the last set_commit: lost when the process ends.
        ix.upsert(a, vec![doc("Claim", "volatile")]).await.unwrap();
    }
    assert!(dir.path().join(a.to_string()).is_dir());
    assert!(dir.path().join(b.to_string()).is_dir());
    let ix = TantivyTextIndex::open(dir.path()).unwrap();
    assert_eq!(ix.commit(a).await.unwrap(), Some(CommitId::new("ca")));
    assert_eq!(ix.commit(b).await.unwrap(), Some(CommitId::new("cb")));
    assert_eq!(
        ids(&ix.search(a, "persisted", None, 9).await.unwrap()),
        vec![da.id]
    );
    assert_eq!(
        ids(&ix.search(b, "persisted", None, 9).await.unwrap()),
        vec![db.id]
    );
    assert!(ix.search(a, "volatile", None, 9).await.unwrap().is_empty());
    assert_eq!(ix.len(a).await.unwrap(), 1);
    // Clearing removes the directory contents too.
    ix.clear(a).await.unwrap();
    assert!(!dir.path().join(a.to_string()).exists());
    let again = TantivyTextIndex::open(dir.path()).unwrap();
    assert_eq!(again.commit(a).await.unwrap(), None);
}

fn all_bytes(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            out.extend(all_bytes(&p));
        } else {
            out.push((p.display().to_string(), std::fs::read(&p).unwrap()));
        }
    }
    out
}

fn contains(hay: &[u8], needle: &str) -> bool {
    let n = needle.as_bytes();
    hay.windows(n.len()).any(|w| w == n)
}

/// Whether any segment's term dictionary of `field` in the index directory has `term`.
fn in_dictionaries(dir: &Path, field: &str, term: &str) -> bool {
    let index = tantivy::Index::open_in_dir(dir).unwrap();
    let f = index.schema().get_field(field).unwrap();
    let reader = index.reader().unwrap();
    let searcher = reader.searcher();
    searcher.segment_readers().iter().any(|s| {
        s.inverted_index(f)
            .unwrap()
            .terms()
            .get(term.as_bytes())
            .unwrap()
            .is_some()
    })
}

#[tokio::test]
async fn purge_leaves_no_term_on_disk_or_in_the_term_dictionary() {
    let dir = tempfile::tempdir().unwrap();
    let t = TenantId::new();
    let ix = TantivyTextIndex::open(dir.path()).unwrap();
    // Several commits, so several segments; the erased words are only in two nodes.
    let keep: Vec<TextDoc> = (0..30)
        .map(|i| doc("Claim", &format!("keepword common filler{i}")))
        .collect();
    let a = doc("Claim", "common xyzzyplugh qwertyuiopasdf");
    let b = doc("Source", "common qwertyuiopasdf zzyzxroad");
    ix.upsert(t, keep[..15].to_vec()).await.unwrap();
    commit_all(&ix, t, "c1").await;
    ix.upsert(t, vec![a.clone()]).await.unwrap();
    commit_all(&ix, t, "c2").await;
    ix.upsert(t, keep[15..].to_vec()).await.unwrap();
    ix.upsert(t, vec![b.clone()]).await.unwrap();
    commit_all(&ix, t, "c3").await;

    let tdir = dir.path().join(t.to_string());
    let words = ["xyzzyplugh", "qwertyuiopasdf", "zzyzxroad"];
    let ids_hex = [a.id.to_string(), b.id.to_string()];
    // Before the purge the terms are in the term dictionaries (the check is meaningful).
    for w in words {
        assert!(in_dictionaries(&tdir, "text", w), "{w}");
    }
    for h in &ids_hex {
        assert!(in_dictionaries(&tdir, "id", h), "{h}");
    }

    ix.purge(t, &[a.id, b.id, NodeId::new()]).await.unwrap();

    let after = all_bytes(&tdir);
    for w in words {
        for (name, bytes) in &after {
            assert!(!contains(bytes, w), "{w} still in {name}");
        }
    }
    for h in &ids_hex {
        for (name, bytes) in &after {
            assert!(!contains(bytes, h), "{h} still in {name}");
        }
    }
    for w in words {
        assert!(!in_dictionaries(&tdir, "text", w), "{w}");
    }
    for h in &ids_hex {
        assert!(!in_dictionaries(&tdir, "id", h), "{h}");
    }
    // The words that stay are still there.
    assert!(in_dictionaries(&tdir, "text", "keepword"));
    // Searches agree, the others are untouched, the recorded commit is kept.
    for w in words {
        assert!(ix.search(t, w, None, 9).await.unwrap().is_empty());
    }
    assert_eq!(ix.len(t).await.unwrap(), 30);
    assert_eq!(ix.commit(t).await.unwrap(), Some(CommitId::new("c3")));
    assert_eq!(ix.search(t, "keepword", None, 99).await.unwrap().len(), 30);
    // Reopened from disk the same.
    drop(ix);
    let ix = TantivyTextIndex::open(dir.path()).unwrap();
    assert_eq!(ix.commit(t).await.unwrap(), Some(CommitId::new("c3")));
    assert_eq!(ix.len(t).await.unwrap(), 30);
    // And the index is writable after a purge.
    ix.upsert(t, vec![doc("Claim", "afterwards")])
        .await
        .unwrap();
    commit_all(&ix, t, "c4").await;
    assert_eq!(ix.search(t, "afterwards", None, 9).await.unwrap().len(), 1);
}

/// The segment ids of the index in `dir`.
fn segment_ids(dir: &Path) -> std::collections::BTreeSet<String> {
    let index = tantivy::Index::open_in_dir(dir).unwrap();
    index
        .searchable_segment_ids()
        .unwrap()
        .into_iter()
        .map(|s| s.uuid_string())
        .collect()
}

/// Spec 0190: a purge rewrites the segments that held the erased nodes and leaves the others
/// (their files, their ids) as they were, so its cost is the size of those segments, not of the
/// tenant's whole index. The erased words are gone from every file all the same.
#[tokio::test]
async fn purge_rewrites_only_the_segments_that_held_the_erased_nodes() {
    let dir = tempfile::tempdir().unwrap();
    let t = TenantId::new();
    let ix = TantivyTextIndex::open(dir.path()).unwrap();
    let first: Vec<TextDoc> = (0..20)
        .map(|i| doc("Claim", &format!("firstbatch common filler{i}")))
        .collect();
    let erased = doc("Claim", "common plughxyzzy secretword");
    let last: Vec<TextDoc> = (0..20)
        .map(|i| doc("Claim", &format!("lastbatch common filler{i}")))
        .collect();
    ix.upsert(t, first.clone()).await.unwrap();
    commit_all(&ix, t, "c1").await;
    ix.upsert(t, vec![erased.clone(), doc("Claim", "common beside")])
        .await
        .unwrap();
    commit_all(&ix, t, "c2").await;
    ix.upsert(t, last.clone()).await.unwrap();
    commit_all(&ix, t, "c3").await;

    let tdir = dir.path().join(t.to_string());
    let before = segment_ids(&tdir);
    assert!(
        before.len() >= 3,
        "a segment at least per commit: {before:?}"
    );
    assert!(in_dictionaries(&tdir, "text", "plughxyzzy"));

    ix.purge(t, &[erased.id]).await.unwrap();

    let after = segment_ids(&tdir);
    // The segment of the erased node was rewritten (a new id); the segments of the other two
    // commits are the same files (before this spec every segment was merged into one).
    assert!(
        after.intersection(&before).count() >= 2,
        "{before:?} -> {after:?}"
    );
    assert!(after.len() >= 3, "{before:?} -> {after:?}");
    assert_ne!(
        after, before,
        "the segment with the erased node was rewritten"
    );
    for (name, bytes) in all_bytes(&tdir) {
        assert!(!contains(&bytes, "plughxyzzy"), "still in {name}");
        assert!(!contains(&bytes, "secretword"), "still in {name}");
        assert!(
            !contains(&bytes, &erased.id.to_string()),
            "id still in {name}"
        );
    }
    assert!(!in_dictionaries(&tdir, "text", "secretword"));
    assert!(in_dictionaries(&tdir, "text", "firstbatch"));
    assert!(in_dictionaries(&tdir, "text", "lastbatch"));
    assert!(
        in_dictionaries(&tdir, "text", "beside"),
        "its neighbour stays"
    );
    assert_eq!(ix.len(t).await.unwrap(), 41);
    assert_eq!(ix.commit(t).await.unwrap(), Some(CommitId::new("c3")));
    assert!(
        ix.search(t, "secretword", None, 9)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(ix.search(t, "beside", None, 9).await.unwrap().len(), 1);
}

#[tokio::test]
async fn purge_clears_the_term_dictionary_in_memory_too() {
    // In memory there are no files to scan; the term dictionary of every segment is checked
    // through a search for a word that only the purged node had, and `len`.
    let ix = TantivyTextIndex::in_memory();
    let t = TenantId::new();
    let a = doc("Claim", "uniqueterm alpha");
    ix.upsert(t, vec![a.clone(), doc("Claim", "alpha beta")])
        .await
        .unwrap();
    commit_all(&ix, t, "c1").await;
    ix.purge(t, &[a.id]).await.unwrap();
    assert!(
        ix.search(t, "uniqueterm", None, 9)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(ix.len(t).await.unwrap(), 1);
    assert_eq!(ix.commit(t).await.unwrap(), Some(CommitId::new("c1")));
}

#[test]
fn tokens_follow_the_store_rule() {
    let t = text_tokens("Hello, WORLD! hello_world 3x4 Straße ÀÉ");
    let want: Vec<&str> = vec!["3x4", "hello", "world", "straße", "àé"];
    let mut got: Vec<String> = t.into_iter().collect();
    got.sort();
    let mut want: Vec<String> = want.into_iter().map(String::from).collect();
    want.sort();
    assert_eq!(got, want);
}

#[tokio::test]
async fn index_words_equal_store_words_for_unicode_text() {
    // The index's own analyzer and `text_tokens` must cut words the same way.
    let ix = TantivyTextIndex::in_memory();
    let t = TenantId::new();
    let text = "Straße ÀÉ Σίσυφος don't x-ray 3x4 日本語 ǅ İstanbul";
    let d = doc("Claim", text);
    ix.upsert(t, vec![d.clone()]).await.unwrap();
    commit_all(&ix, t, "c1").await;
    for w in text.split_whitespace() {
        let hits = ix.search(t, w, None, 3).await.unwrap();
        assert_eq!(ids(&hits), vec![d.id], "word {w:?}");
    }
    // Every word of the store's rule is in the index.
    assert!(text_tokens(text).contains("i\u{307}stanbul"));
}

fn node(ty: &str, props: serde_json::Value) -> Node {
    let props: BTreeMap<String, serde_json::Value> = props
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    Node {
        id: NodeId::new(),
        ty: TypeName::new(ty),
        props,
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

#[test]
fn node_document_covers_every_string_in_props() {
    let n = node(
        "Claim",
        json!({"statement": "The Depot", "n": 5, "tags": ["Red", {"deep": "blue sky"}], "b": true}),
    );
    let d = text_doc_of(&n).unwrap();
    assert_eq!(d.id, n.id);
    assert_eq!(d.ty, n.ty);
    assert_eq!(d.text, "blue depot red sky the");
    assert!(text_doc_of(&node("Claim", json!({"n": 1}))).is_none());
    assert!(text_doc_of(&node("Claim", json!({"s": " ! "}))).is_none());
}

struct Fx {
    tenant: TenantId,
    ctx: TenantCtx,
    store: Arc<MemoryStore>,
}

async fn fx() -> Fx {
    let tenant = TenantId::new();
    let ctx = sys(tenant);
    let store = Arc::new(MemoryStore::new());
    store.create_graph(&ctx, meta()).await.unwrap();
    Fx { tenant, ctx, store }
}

impl Fx {
    async fn commit(&self, cs: ChangeSet) -> Commit {
        self.store
            .commit(&self.ctx, &BranchName::main(), None, cs, meta())
            .await
            .unwrap()
    }
    fn indexer(&self) -> (TextIndexer, Arc<TantivyTextIndex>) {
        let ix = Arc::new(TantivyTextIndex::in_memory());
        (TextIndexer::new(self.store.clone(), ix.clone()), ix)
    }
}

/// The ids in rank order per query. Scores are not compared: tantivy counts deleted
/// documents in its statistics until a merge removes them, so two histories that reach the
/// same documents can score slightly differently.
async fn snapshot(ix: &TantivyTextIndex, t: TenantId, queries: &[&str]) -> Vec<Vec<NodeId>> {
    let mut out = Vec::new();
    for q in queries {
        out.push(ids(&ix.search(t, q, None, 50).await.unwrap()));
    }
    out
}

const QUERIES: &[&str] = &[
    "alpha",
    "beta",
    "gamma",
    "delta",
    "alpha beta gamma",
    "omega",
    "common",
    "epsilon zeta",
];

#[tokio::test]
async fn apply_rebuild_and_catch_up_agree_after_edits_and_deletions() {
    let f = fx().await;
    let (applied, ai) = f.indexer();
    let (rebuilt, ri) = f.indexer();
    let (caught, ci) = f.indexer();
    let t = f.tenant;

    let n: Vec<Node> = vec![
        node("Claim", json!({"statement": "alpha beta common"})),
        node("Claim", json!({"statement": "gamma common"})),
        node(
            "Person",
            json!({"name": "delta alpha", "bio": "common words"}),
        ),
        node("Claim", json!({"statement": "omega common"})),
        node("Thing", json!({"count": 3})),
    ];
    let mut commits = Vec::new();
    let mut cs = ChangeSet::new();
    for x in &n {
        cs.put_node(x.clone());
    }
    commits.push(f.commit(cs).await);
    // Edit one, delete one, add one.
    let mut cs = ChangeSet::new();
    let mut edited = n[0].clone();
    edited
        .props
        .insert("statement".into(), json!("epsilon zeta common"));
    cs.put_node(edited);
    cs.delete_node(n[1].id);
    cs.put_node(node("Source", json!({"title": "alpha beta"})));
    commits.push(f.commit(cs).await);
    // Edit to no words (leaves the index), then delete another.
    let mut cs = ChangeSet::new();
    let mut blank = n[2].clone();
    blank.props.clear();
    cs.put_node(blank);
    cs.delete_node(n[3].id);
    commits.push(f.commit(cs).await);

    // The ordinary path: every commit applied as it is made.
    for c in &commits {
        applied.apply(&f.ctx, c).await.unwrap();
    }
    // Rebuild from nothing; catch up from nothing (a rebuild), and from the first commit.
    let r = rebuilt.rebuild(&f.ctx).await.unwrap();
    assert_eq!(r, 2, "the edited claim and the source have words");
    assert_eq!(caught.catch_up(&f.ctx).await.unwrap(), CatchUp::Rebuilt(2));
    assert_eq!(caught.catch_up(&f.ctx).await.unwrap(), CatchUp::Current);

    let head = f.store.resolve(&f.ctx, &Ref::main()).await.unwrap();
    for ix in [&ai, &ri, &ci] {
        assert_eq!(ix.commit(t).await.unwrap(), Some(head.clone()));
        assert_eq!(ix.len(t).await.unwrap(), 2);
    }
    let want = snapshot(&ai, t, QUERIES).await;
    assert!(want.iter().any(|h| !h.is_empty()));
    assert_eq!(snapshot(&ri, t, QUERIES).await, want);
    assert_eq!(snapshot(&ci, t, QUERIES).await, want);

    // A catch-up from an earlier commit applies the diff and lands on the same answers.
    let (late, li) = f.indexer();
    late.apply(&f.ctx, &commits[0]).await.unwrap();
    assert_eq!(li.commit(t).await.unwrap(), Some(commits[0].id.clone()));
    assert_eq!(late.catch_up(&f.ctx).await.unwrap(), CatchUp::Applied(5));
    assert_eq!(li.commit(t).await.unwrap(), Some(head.clone()));
    assert_eq!(snapshot(&li, t, QUERIES).await, want);

    // More commits after the others are in step: all paths keep agreeing.
    let mut cs = ChangeSet::new();
    cs.put_node(node("Claim", json!({"statement": "alpha gamma newest"})));
    cs.delete_node(n[0].id);
    let c4 = f.commit(cs).await;
    applied.apply(&f.ctx, &c4).await.unwrap();
    assert_eq!(caught.catch_up(&f.ctx).await.unwrap(), CatchUp::Applied(2));
    rebuilt.rebuild(&f.ctx).await.unwrap();
    late.catch_up(&f.ctx).await.unwrap();
    let want = snapshot(&ai, t, QUERIES).await;
    for ix in [&ri, &ci, &li] {
        assert_eq!(snapshot(ix, t, QUERIES).await, want);
        assert_eq!(ix.commit(t).await.unwrap(), Some(c4.id.clone()));
    }
}

#[tokio::test]
async fn indexer_needs_a_system_context() {
    let f = fx().await;
    let (indexer, ix) = f.indexer();
    let person = TenantCtx::new(
        f.tenant,
        Region::new("us-east"),
        Actor::Person(PersonId::new()),
    );
    let mut cs = ChangeSet::new();
    cs.put_node(node("Claim", json!({"s": "x"})));
    let c = f.commit(cs).await;
    assert!(matches!(
        indexer.apply(&person, &c).await,
        Err(IndexError::NotSystem)
    ));
    assert!(matches!(
        indexer.rebuild(&person).await,
        Err(IndexError::NotSystem)
    ));
    assert!(matches!(
        indexer.catch_up(&person).await,
        Err(IndexError::NotSystem)
    ));
    assert_eq!(ix.len(f.tenant).await.unwrap(), 0);
}

#[tokio::test]
async fn search_all_needs_every_word_and_search_still_needs_one() {
    let ix = TantivyTextIndex::in_memory();
    let t = TenantId::new();
    let both = doc("FileItem", "the quarterly budget report for sales");
    let one = doc("FileItem", "the budget only");
    let other = doc("FileItem", "a report only");
    ix.upsert(t, vec![both.clone(), one.clone(), other.clone()])
        .await
        .unwrap();
    commit_all(&ix, t, "c1").await;

    let all = ix.search_all(t, "Budget REPORT", None, 10).await.unwrap();
    assert_eq!(ids(&all), vec![both.id]);
    let any = ix.search(t, "budget report", None, 10).await.unwrap();
    assert_eq!(any.len(), 3);
    // One word: the same as the plain search. A word nobody has: nothing.
    assert_eq!(
        ids(&ix.search_all(t, "budget", None, 10).await.unwrap()).len(),
        2
    );
    assert!(
        ix.search_all(t, "budget zebra", None, 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(ix.search_all(t, "  ", None, 10).await.unwrap().is_empty());
    // The type filter still applies.
    assert!(
        ix.search_all(t, "budget report", Some(&[TypeName::new("Claim")]), 10)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn changes_since_names_current_changed_and_rebuild() {
    use ko_index::{Delta, RebuildReason, changes_since};
    let store = MemoryStore::new();
    let tenant = TenantId::new();
    let ctx = sys(tenant);
    let first = store.create_graph(&ctx, meta()).await.unwrap();
    // Nothing recorded: rebuild.
    let d = changes_since(&store, &ctx, None).await.unwrap();
    assert_eq!(
        d,
        Delta::Rebuild {
            head: first.id.clone(),
            why: RebuildReason::NoCommit
        }
    );
    // At the head: current.
    assert_eq!(
        changes_since(&store, &ctx, Some(&first.id)).await.unwrap(),
        Delta::Current
    );
    // After a commit: the nodes it changed, and only them.
    let node = Node {
        id: NodeId::new(),
        ty: TypeName::new("Topic"),
        props: [("name".to_owned(), json!("budget"))].into_iter().collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    };
    let mut changes = ChangeSet::default();
    changes.put_node(node.clone());
    let second = store
        .commit(&ctx, &BranchName::main(), Some(&first.id), changes, meta())
        .await
        .unwrap();
    assert_eq!(
        changes_since(&store, &ctx, Some(&first.id)).await.unwrap(),
        Delta::Changed {
            head: second.id.clone(),
            ids: vec![node.id]
        }
    );
    // An index ahead of the head the caller sees is current, not set back.
    assert_eq!(
        changes_since(&store, &ctx, Some(&second.id)).await.unwrap(),
        Delta::Current
    );
    // A commit the history never had: rebuild, as purged.
    let d = changes_since(&store, &ctx, Some(&CommitId::new("nope")))
        .await
        .unwrap();
    assert!(matches!(
        d,
        Delta::Rebuild {
            why: RebuildReason::Purged,
            ..
        }
    ));
}
