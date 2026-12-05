//! Spec 0087: the object-store backend on a real S3 server that enforces conditional writes
//! (MinIO, in the `s3` workflow).
//!
//! Every test returns at once, saying so on stderr, unless `KO_TEST_S3_URI` (`s3://bucket/prefix`)
//! is set; the engine reads its endpoint, region and keys from the `AWS_*` variables. Each test
//! works under its own random prefix below that URI and deletes it afterwards. The stores are
//! built with the default configuration (no `allow_unconditional_pointer`).
//!
//! `KO_TEST_S3_UNCONDITIONAL=1` is a local switch for a server that ignores `If-None-Match` and
//! `If-Match` (Garage v1.0.1): the stores then run with `allow_unconditional_pointer`, and the
//! assertions that only an enforcing server can satisfy are skipped (each says so on stderr).
//! CI does not set it.
//!
//! Run with `--test-threads=1 --nocapture`, as the workflow does.
#![recursion_limit = "512"]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use futures::TryStreamExt;
use ko_kernel::{
    Actor, BranchName, Cause, CommitMeta, Edge, Node, NodeId, Region, TenantCtx, TenantId, TypeName,
};
use ko_store::{ChangeSet, Purge, Ref, Replacement, Store, StoreError};
use ko_store_omnigraph::{OmnigraphConfig, OmnigraphStore};
use object_store::aws::AmazonS3Builder;
use object_store::path::Path as KeyPath;
use object_store::{ObjectStore, ObjectStoreExt};
use serde_json::{Value, json};

const SECRET: &str = "zebrafish";
/// What a failed purge means on a server that ignores the conditions (`Unsupported`).
const REFUSED: &str = "the purge failed (Unsupported means the store refused it because the server does not enforce If-None-Match / If-Match)";

// ---- environment ----------------------------------------------------------------------------

/// Where a test runs: the bucket, its own key prefix, and a client to look at the bytes.
struct Run {
    bucket: String,
    /// `<prefix of the URI>/run-<id>`, no slashes at the ends.
    key_prefix: String,
    client: Arc<dyn ObjectStore>,
    /// `KO_TEST_S3_UNCONDITIONAL=1`: the server is known not to enforce conditions.
    unconditional: bool,
}

/// `None` (after one line on stderr) unless `KO_TEST_S3_URI` is set.
fn run_or_skip(test: &str) -> Option<Run> {
    let Ok(uri) = std::env::var("KO_TEST_S3_URI") else {
        eprintln!("real_s3::{test}: skipped (KO_TEST_S3_URI is not set)");
        return None;
    };
    let rest = uri
        .strip_prefix("s3://")
        .unwrap_or_else(|| panic!("KO_TEST_S3_URI must look like s3://bucket/prefix"));
    let (bucket, base) = rest.split_once('/').unwrap_or((rest, ""));
    let base = base.trim_matches('/');
    let key_prefix = if base.is_empty() {
        format!("run-{}", TenantId::new())
    } else {
        format!("{base}/run-{}", TenantId::new())
    };
    // The same client the engine builds from the standard variables.
    let mut builder = AmazonS3Builder::from_env().with_bucket_name(bucket);
    if let Ok(endpoint) = std::env::var("AWS_ENDPOINT_URL") {
        builder = builder.with_endpoint(&endpoint);
        let http = endpoint.starts_with("http://")
            || matches!(
                std::env::var("AWS_ALLOW_HTTP").as_deref(),
                Ok("true" | "1" | "TRUE" | "True")
            );
        if http {
            builder = builder.with_allow_http(true);
        }
    }
    let client: Arc<dyn ObjectStore> = Arc::new(
        builder
            .build()
            .expect("an S3 client from the AWS_* variables"),
    );
    let unconditional = std::env::var("KO_TEST_S3_UNCONDITIONAL").is_ok_and(|v| v == "1");
    if unconditional {
        eprintln!(
            "real_s3::{test}: KO_TEST_S3_UNCONDITIONAL=1, assertions that need an enforcing server are skipped"
        );
    }
    Some(Run {
        bucket: bucket.to_owned(),
        key_prefix,
        client,
        unconditional,
    })
}

impl Run {
    fn root(&self) -> String {
        format!("s3://{}/{}", self.bucket, self.key_prefix)
    }

    async fn store(&self) -> OmnigraphStore {
        let mut config = OmnigraphConfig::new(self.root());
        config.allow_unconditional_pointer = self.unconditional;
        OmnigraphStore::open(config).await.unwrap()
    }

    /// Every object under the tenant's prefix, read in full: key relative to the tenant.
    async fn objects(&self, ctx: &TenantCtx) -> BTreeMap<String, Vec<u8>> {
        let base = format!("{}/{}/", self.key_prefix, ctx.tenant());
        let metas: Vec<_> = self
            .client
            .list(Some(&KeyPath::from(format!(
                "{}/{}",
                self.key_prefix,
                ctx.tenant()
            ))))
            .try_collect()
            .await
            .unwrap();
        let mut out = BTreeMap::new();
        for m in metas {
            let bytes = self
                .client
                .get(&m.location)
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap()
                .to_vec();
            let key = m.location.to_string();
            out.insert(key.strip_prefix(&base).unwrap_or(&key).to_owned(), bytes);
        }
        out
    }

    async fn delete_everything(&self) {
        let metas: Vec<_> = self
            .client
            .list(Some(&KeyPath::from(self.key_prefix.clone())))
            .try_collect()
            .await
            .unwrap_or_default();
        for m in metas {
            let _ = self.client.delete(&m.location).await;
        }
    }
}

/// Removes the run's objects when the test ends, passing or panicking.
struct Cleanup(Arc<Run>);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let run = Arc::clone(&self.0);
        let _ = std::thread::spawn(move || {
            if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                rt.block_on(run.delete_everything());
            }
        })
        .join();
    }
}

fn arc(run: Run) -> (Arc<Run>, Cleanup) {
    let run = Arc::new(run);
    (Arc::clone(&run), Cleanup(run))
}

// ---- fixtures -------------------------------------------------------------------------------

fn ctx_of(tenant: TenantId) -> TenantCtx {
    TenantCtx::new(tenant, Region::new("us-east"), Actor::System)
}

fn meta(s: i64) -> CommitMeta {
    CommitMeta {
        actor: Actor::System,
        cause: Cause::Human,
        message: format!("m{s}"),
        derived_from: vec![],
        at: Utc.timestamp_opt(1_700_000_000 + s, 0).unwrap(),
    }
}

fn node(ty: &str, k: &str, v: &str) -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new(ty),
        props: [(k.to_owned(), json!(v))].into_iter().collect(),
        labels: Default::default(),
        scopes: Default::default(),
    }
}

fn with(n: &Node, k: &str, v: Value) -> Node {
    let mut n = n.clone();
    n.props.insert(k.to_owned(), v);
    n
}

fn cs(f: impl FnOnce(&mut ChangeSet)) -> ChangeSet {
    let mut c = ChangeSet::new();
    f(&mut c);
    c
}

async fn put(store: &OmnigraphStore, ctx: &TenantCtx, t: i64, f: impl FnOnce(&mut ChangeSet)) {
    store
        .commit(ctx, &BranchName::main(), None, cs(f), meta(t))
        .await
        .unwrap();
}

/// A tenant whose first commit holds the secret, and a purge that erases it.
struct Tenant {
    ctx: TenantCtx,
    claim: Node,
    /// The first commit (the one that holds the secret).
    first: ko_kernel::CommitId,
    purge: Purge,
}

async fn seed(store: &OmnigraphStore) -> Tenant {
    let ctx = ctx_of(TenantId::new());
    store.create_graph(&ctx, meta(0)).await.unwrap();
    let claim = node("Claim", "statement", &format!("the {SECRET} is blue"));
    let doc = node("Doc", "t", "plain");
    let edge = Edge::new("about", claim.id, doc.id);
    put(store, &ctx, 1, |s| {
        s.put_node(claim.clone())
            .put_node(doc.clone())
            .put_edge(edge.clone());
    })
    .await;
    let first = store.resolve(&ctx, &Ref::main()).await.unwrap();
    let erased = with(&claim, "statement", json!("[erased]"));
    put(store, &ctx, 2, |s| {
        s.put_node(erased.clone());
    })
    .await;
    let before = store.resolve(&ctx, &Ref::main()).await.unwrap();
    let mut purge = Purge::new(before);
    purge.nodes.insert(
        claim.id,
        Replacement::Props(
            [("statement".to_owned(), json!("[erased]"))]
                .into_iter()
                .collect(),
        ),
    );
    Tenant {
        ctx,
        claim,
        first,
        purge,
    }
}

fn contains(hay: &[u8], needle: &str) -> bool {
    let n = needle.as_bytes();
    hay.windows(n.len()).any(|w| w == n)
}

/// The objects whose key or bytes hold `needle`.
fn holding(all: &BTreeMap<String, Vec<u8>>, needle: &str) -> Vec<String> {
    all.iter()
        .filter(|(k, v)| k.contains(needle) || contains(v, needle))
        .map(|(k, _)| k.clone())
        .collect()
}

/// The first path segment of every object (generation directories and the pointer).
fn entries(all: &BTreeMap<String, Vec<u8>>) -> Vec<String> {
    let set: std::collections::BTreeSet<String> = all
        .keys()
        .map(|k| k.split('/').next().unwrap_or_default().to_owned())
        .collect();
    set.into_iter().collect()
}

/// The generation the pointer names.
fn pointer(all: &BTreeMap<String, Vec<u8>>) -> String {
    let Some(bytes) = all.get("graph.current") else {
        return "(no pointer object)".to_owned();
    };
    String::from_utf8_lossy(bytes)
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// Whether `name` is a generation made by an attempt of generation number `n`.
fn is_attempt_of(name: &str, n: u64) -> bool {
    name.strip_prefix(&format!("graph.omni.g{n}."))
        .is_some_and(|id| !id.is_empty() && !id.contains('.'))
}

/// What a reader must see after the purge: the erased text at the first commit, the other
/// rows untouched, the edge present.
async fn assert_reads_purged(store: &OmnigraphStore, t: &Tenant, docs_at_head: usize, who: &str) {
    let ctx = &t.ctx;
    assert!(store.graph_exists(ctx).await.unwrap(), "{who}: graph gone");
    let at = Ref::Commit(t.first.clone());
    let claims = store
        .nodes_by_type(ctx, &at, &TypeName::new("Claim"))
        .await
        .unwrap();
    assert_eq!(claims.len(), 1, "{who}");
    assert_eq!(claims[0].props["statement"], json!("[erased]"), "{who}");
    let head = Ref::main();
    let docs = store
        .nodes_by_type(ctx, &head, &TypeName::new("Doc"))
        .await
        .unwrap();
    assert_eq!(docs.len(), docs_at_head, "{who}");
    assert!(docs.iter().any(|d| d.props["t"] == json!("plain")), "{who}");
    assert_eq!(
        store
            .edges_from(ctx, &head, t.claim.id, None)
            .await
            .unwrap()
            .len(),
        1,
        "{who}"
    );
    assert!(
        store
            .get_node(ctx, &head, t.claim.id)
            .await
            .unwrap()
            .is_some(),
        "{who}"
    );
}

// ---- tests ----------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_store_on_the_same_root_reads_what_the_first_wrote() {
    let Some(run) = run_or_skip("a_second_store_on_the_same_root_reads_what_the_first_wrote")
    else {
        return;
    };
    let (run, _cleanup) = arc(run);
    let writer = run.store().await;
    let ctx = ctx_of(TenantId::new());
    assert!(!writer.graph_exists(&ctx).await.unwrap());
    writer.create_graph(&ctx, meta(0)).await.unwrap();
    let a = node("Doc", "t", "alpha");
    let b = node("Doc", "t", "beta");
    let e = Edge::new("about", a.id, b.id);
    put(&writer, &ctx, 1, |s| {
        s.put_node(a.clone())
            .put_node(b.clone())
            .put_edge(e.clone());
    })
    .await;

    // Another process on the same bucket is another store value.
    let reader = run.store().await;
    assert!(reader.graph_exists(&ctx).await.unwrap());
    let got = reader
        .get_node(&ctx, &Ref::main(), a.id)
        .await
        .unwrap()
        .expect("the node written by the first store");
    assert_eq!(got.props["t"], json!("alpha"));
    let docs = reader
        .nodes_by_type(&ctx, &Ref::main(), &TypeName::new("Doc"))
        .await
        .unwrap();
    assert_eq!(docs.len(), 2);
    assert_eq!(
        reader
            .edges_from(&ctx, &Ref::main(), a.id, None)
            .await
            .unwrap()
            .len(),
        1
    );
    let log = reader.log(&ctx, &Ref::main(), 10).await.unwrap();
    assert_eq!(log.len(), 2, "genesis and one commit");

    // A tenant that was never created is not found, and another tenant does not see the data.
    let other = ctx_of(TenantId::new());
    assert!(!reader.graph_exists(&other).await.unwrap());
    // The objects are under this run's prefix and this tenant's directory only.
    let objs = run.objects(&ctx).await;
    assert!(
        objs.keys().all(|k| k.starts_with("graph.omni/")),
        "{:?}",
        entries(&objs)
    );
    assert!(!objs.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_server_that_enforces_conditions_does_not_block_the_purge() {
    let Some(run) = run_or_skip("a_server_that_enforces_conditions_does_not_block_the_purge")
    else {
        return;
    };
    let (run, _cleanup) = arc(run);
    // Default configuration: this is what a deployment gets. (With the local switch the
    // store allows the unconditional pointer and cannot be asked.)
    if run.unconditional {
        eprintln!(
            "real_s3::purge_blocked: skipped, the store is built with allow_unconditional_pointer"
        );
        return;
    }
    let store = run.store().await;
    let t = seed(&store).await;
    let first = store.purge_blocked(&t.ctx).await.unwrap();
    assert_eq!(
        first, None,
        "this server does not enforce If-None-Match / If-Match on PutObject (purge_blocked says \
         {first:?}): this test is for servers that do, such as MinIO. On Garage v1.0.1 it is expected to fail"
    );
    // The answer is kept: a second call says the same and the probe leaves no object behind.
    assert_eq!(store.purge_blocked(&t.ctx).await.unwrap(), None);
    let all = run
        .client
        .list(Some(&KeyPath::from(run.key_prefix.clone())));
    let keys: Vec<String> = all
        .map_ok(|m| m.location.to_string())
        .try_collect()
        .await
        .unwrap();
    assert!(
        keys.iter().all(|k| !k.contains("conditional-probe")),
        "the probe object was not removed: {keys:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_erased_text_is_in_no_object_after_the_purge() {
    let Some(run) = run_or_skip("an_erased_text_is_in_no_object_after_the_purge") else {
        return;
    };
    let (run, _cleanup) = arc(run);
    let store = run.store().await;
    let t = seed(&store).await;

    // Another tenant with the same text is left alone.
    let other = ctx_of(TenantId::new());
    store.create_graph(&other, meta(0)).await.unwrap();
    let theirs = node("Claim", "statement", SECRET);
    put(&store, &other, 1, |s| {
        s.put_node(theirs.clone());
    })
    .await;
    let other_before = run.objects(&other).await;
    assert!(!holding(&other_before, SECRET).is_empty(), "fixture");

    let before = run.objects(&t.ctx).await;
    assert!(
        !holding(&before, SECRET).is_empty(),
        "fixture: the text is in the bucket before the purge"
    );
    assert_eq!(entries(&before), ["graph.omni"]);

    let done = store.purge_history(&t.ctx, &t.purge).await.expect(REFUSED);
    assert!(done.versions >= 1, "{done:?}");
    assert!(done.commits.contains(&t.first), "{done:?}");

    let after = run.objects(&t.ctx).await;
    let left = holding(&after, SECRET);
    assert!(left.is_empty(), "text left in {left:?}");
    // Spec 0088: a generation is named by its attempt, `graph.omni.g1.<id>`; the only
    // generation left is the one the pointer names, and no marker is left.
    let g1 = pointer(&after);
    assert!(is_attempt_of(&g1, 1), "{g1}");
    assert_eq!(entries(&after), ["graph.current", g1.as_str()]);
    assert_eq!(run.objects(&other).await, other_before);
    assert_reads_purged(&store, &t, 1, "same store").await;

    // Idempotent, and a store that starts afterwards reads the rebuilt graph.
    assert_eq!(
        store
            .purge_history(&t.ctx, &t.purge)
            .await
            .unwrap()
            .versions,
        0
    );
    let restarted = run.store().await;
    assert_reads_purged(&restarted, &t, 1, "restarted store").await;
    assert_eq!(
        restarted.redacted_commits(&t.ctx).await.unwrap(),
        done.commits
    );

    // Work continues, and a second purge moves the pointer on and deletes the first
    // generation (the If-Match path).
    put(&restarted, &t.ctx, 3, |s| {
        s.put_node(node("Doc", "t", "after"));
    })
    .await;
    let doc2 = node("Doc", "t", &format!("{SECRET} again"));
    put(&restarted, &t.ctx, 4, |s| {
        s.put_node(doc2.clone());
    })
    .await;
    let erased = with(&doc2, "t", json!("[erased]"));
    put(&restarted, &t.ctx, 5, |s| {
        s.put_node(erased.clone());
    })
    .await;
    let mut second = Purge::new(restarted.resolve(&t.ctx, &Ref::main()).await.unwrap());
    second.nodes.insert(
        doc2.id,
        Replacement::Props([("t".to_owned(), json!("[erased]"))].into_iter().collect()),
    );
    assert!(
        !holding(&run.objects(&t.ctx).await, SECRET).is_empty(),
        "fixture"
    );
    let again = restarted
        .purge_history(&t.ctx, &second)
        .await
        .expect(REFUSED);
    assert!(again.versions >= 1, "{again:?}");
    let last = run.objects(&t.ctx).await;
    let g2 = pointer(&last);
    assert!(is_attempt_of(&g2, 2), "{g2}");
    assert_eq!(entries(&last), ["graph.current", g2.as_str()]);
    assert!(holding(&last, SECRET).is_empty());
    assert_reads_purged(&restarted, &t, 3, "after the second purge").await;
}

/// Two store values on one root purge the same tenant at the same moment, several times over
/// (a fresh tenant per round). `src/purge.rs` says what each may do: the pointer is created
/// with `If-None-Match: *` (or swapped with `If-Match`), so one switch wins; the other purger
/// either lost (`Backend("graph pointer changed during the purge; another writer won")`: at the
/// switch, or because its build broke after the winner moved the pointer; it deletes only its own
/// build, spec 0088) or read the pointer after the winner and found nothing left to rewrite
/// (`Ok` with zero versions).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_purgers_race_for_the_pointer_and_one_complete_generation_survives() {
    const ROUNDS: usize = 4;
    let Some(run) =
        run_or_skip("two_purgers_race_for_the_pointer_and_one_complete_generation_survives")
    else {
        return;
    };
    let (run, _cleanup) = arc(run);
    if run.unconditional {
        eprintln!(
            "real_s3::race: this server does not enforce conditions: exclusivity cannot be proven \
             here, only what the purgers do is reported"
        );
    }
    let a = Arc::new(run.store().await);
    let b = Arc::new(run.store().await);
    let mut problems: Vec<String> = Vec::new();
    let mut lost_races = 0usize;
    let mut nothing_to_do = 0usize;

    for round in 0..ROUNDS {
        let t = seed(&a).await;
        // The second store has the tenant open, as a second server process would.
        assert!(b.graph_exists(&t.ctx).await.unwrap());
        let _ = b.get_node(&t.ctx, &Ref::main(), t.claim.id).await.unwrap();

        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let spawn = |store: Arc<OmnigraphStore>| {
            let ctx = t.ctx.clone();
            let purge = t.purge.clone();
            let barrier = Arc::clone(&barrier);
            tokio::spawn(async move {
                barrier.wait().await;
                store.purge_history(&ctx, &purge).await
            })
        };
        let (ra, rb) = tokio::join!(spawn(Arc::clone(&a)), spawn(Arc::clone(&b)));
        let results = [("a", ra.unwrap()), ("b", rb.unwrap())];
        if results
            .iter()
            .any(|(_, r)| matches!(r, Err(StoreError::Unsupported)))
        {
            problems.push(format!(
                "round {round}: the purge was refused (Unsupported): this server does not enforce If-None-Match / If-Match"
            ));
            break;
        }

        let mut winners = 0;
        for (who, r) in &results {
            match r {
                Ok(p) if p.versions > 0 => winners += 1,
                Ok(_) => nothing_to_do += 1,
                Err(StoreError::Backend(m)) if m.contains("another writer won") => {
                    lost_races += 1;
                }
                Err(e) => problems.push(format!("round {round}: purger {who}: unexpected {e:?}")),
            }
        }
        eprintln!(
            "real_s3::race round {round}: a={:?} b={:?}",
            results[0].1.as_ref().map(|p| p.versions),
            results[1].1.as_ref().map(|p| p.versions),
        );
        if !run.unconditional && winners != 1 {
            problems.push(format!(
                "round {round}: {winners} purgers report a successful rewrite, expected exactly one: {results:?}"
            ));
        }

        // The pointer names one generation, and it is the only generation left.
        let after = run.objects(&t.ctx).await;
        let live = pointer(&after);
        if !live.starts_with("graph.omni.g") {
            problems.push(format!("round {round}: the pointer names {live:?}"));
        }
        let expect = {
            let mut v = vec!["graph.current".to_owned(), live.clone()];
            v.sort();
            v
        };
        if !run.unconditional {
            if entries(&after) != expect {
                problems.push(format!(
                    "round {round}: objects under the tenant are {:?}, expected {expect:?}",
                    entries(&after)
                ));
            }
        } else {
            // A server that ignores the conditions lets both purgers "win" the pointer write: the
            // later write stands and the generation the first one switched to is named by
            // nothing. Nothing may delete the named one, and nothing but generations of attempts
            // may be left.
            let got = entries(&after);
            let others: Vec<&String> = got
                .iter()
                .filter(|n| **n != "graph.current" && **n != live)
                .collect();
            if !got.contains(&live) || others.iter().any(|n| !n.starts_with("graph.omni.g1.")) {
                problems.push(format!(
                    "round {round}: objects under the tenant are {got:?}, the pointer names {live}"
                ));
            }
            eprintln!(
                "real_s3::race round {round}: {} orphaned generation(s) left (no conditions enforced)",
                others.len()
            );
        }
        let left = holding(&after, SECRET);
        if !left.is_empty() {
            problems.push(format!("round {round}: erased text left in {left:?}"));
        }

        // A store that never took part reads the survivor in full, and so do the purgers.
        let c = Arc::new(run.store().await);
        let readers = [
            ("third store", Arc::clone(&c)),
            ("purger a", Arc::clone(&a)),
            ("purger b", Arc::clone(&b)),
        ];
        for (who, store) in readers {
            let who = format!("round {round}: {who}");
            let (ctx, claim, first) = (t.ctx.clone(), t.claim.id, t.first.clone());
            let outcome = tokio::spawn(async move {
                let claims = store
                    .nodes_by_type(&ctx, &Ref::Commit(first), &TypeName::new("Claim"))
                    .await?;
                let head = store.get_node(&ctx, &Ref::main(), claim).await?;
                let docs = store
                    .nodes_by_type(&ctx, &Ref::main(), &TypeName::new("Doc"))
                    .await?;
                Ok::<_, StoreError>((claims, head.is_some(), docs.len()))
            })
            .await
            .unwrap();
            match outcome {
                Ok((claims, head, docs)) => {
                    if claims.len() != 1 || claims[0].props["statement"] != json!("[erased]") {
                        problems.push(format!("{who}: the first commit reads {claims:?}"));
                    }
                    if !head || docs != 1 {
                        problems.push(format!("{who}: head reads node={head} docs={docs}"));
                    }
                }
                Err(e) => problems.push(format!("{who}: cannot read the survivor: {e:?}")),
            }
        }
        // And the survivor accepts work.
        let fresh = node("Doc", "t", "after the race");
        if let Err(e) = c
            .commit(
                &t.ctx,
                &BranchName::main(),
                None,
                cs(|s| {
                    s.put_node(fresh.clone());
                }),
                meta(9),
            )
            .await
        {
            problems.push(format!("round {round}: cannot write after the race: {e:?}"));
        }
    }
    eprintln!(
        "real_s3::race: {ROUNDS} rounds, {lost_races} lost pointer races, {nothing_to_do} purgers with nothing left to do"
    );
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// Repeated reads at one commit do not get slower. The request counter of `tests/read_cost.rs`
/// lives in the engine's simulated bucket and cannot see a real server, so this times the
/// rounds: once the commit has been read, a round is the freshness probe of the branch head and
/// nothing else, so no later round may cost much more than the first warm one, and the sum of
/// the last rounds may not exceed the sum of the first ones by more than the noise.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repeated_reads_at_one_commit_do_not_get_slower() {
    let Some(run) = run_or_skip("repeated_reads_at_one_commit_do_not_get_slower") else {
        return;
    };
    let (run, _cleanup) = arc(run);
    let store = run.store().await;
    let ctx = ctx_of(TenantId::new());
    store.create_graph(&ctx, meta(0)).await.unwrap();
    let (a, b2, c) = (
        node("Doc", "t", "a"),
        node("Doc", "t", "b"),
        node("Doc", "t", "c"),
    );
    let e = Edge::new("about", a.id, b2.id);
    put(&store, &ctx, 1, |s| {
        s.put_node(a.clone())
            .put_node(b2.clone())
            .put_node(c.clone())
            .put_edge(e.clone());
    })
    .await;
    let at = Ref::Commit(store.resolve(&ctx, &Ref::main()).await.unwrap());

    async fn round(store: &OmnigraphStore, ctx: &TenantCtx, at: &Ref, a: &Node) -> Duration {
        let t0 = Instant::now();
        assert!(store.get_node(ctx, at, a.id).await.unwrap().is_some());
        assert_eq!(
            store
                .nodes_by_type(ctx, at, &TypeName::new("Doc"))
                .await
                .unwrap()
                .len(),
            3
        );
        assert_eq!(
            store.edges_from(ctx, at, a.id, None).await.unwrap().len(),
            1
        );
        assert_eq!(store.edges_to(ctx, at, a.id, None).await.unwrap().len(), 0);
        let head = store.resolve(ctx, at).await.unwrap();
        store.get_commit(ctx, &head).await.unwrap();
        t0.elapsed()
    }

    // A reader that is not the writer, so its first round is cold.
    let reader = run.store().await;
    let mut times = Vec::new();
    for _ in 0..13 {
        times.push(round(&reader, &ctx, &at, &a).await);
    }
    let ms: Vec<u128> = times.iter().map(Duration::as_millis).collect();
    eprintln!("real_s3::read_cost: round times in ms {ms:?}");
    let sum = |r: std::ops::Range<usize>| -> u128 { ms[r].iter().sum() };
    let early = sum(1..5);
    let late = sum(9..13);
    // Noise allowance: twice the early rounds plus 200 ms.
    assert!(
        late <= early * 2 + 200,
        "reads got slower with repetition: rounds {ms:?}"
    );
    // A warm round is far cheaper than the cold one (which opens every table).
    let warm_max = ms[1..].iter().max().copied().unwrap_or(0);
    assert!(
        warm_max <= ms[0].max(200) * 2,
        "a warm round cost more than the cold one: rounds {ms:?}"
    );
}
