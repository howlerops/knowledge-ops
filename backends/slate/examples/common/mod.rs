//! Shared helpers of the measurement binaries: a seeded generator, fixtures, store openers.
#![allow(dead_code, clippy::unwrap_used)]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ko_kernel::{
    Actor, Cause, CommitMeta, LabelSet, Node, NodeId, Region, TenantCtx, TenantId, TypeName,
};
use ko_store_slate::SlateGraph;
use ko_store_slate::slate_slatedb::SlateStore;
use slatedb::Db;
use slatedb::config::Settings;
use slatedb::object_store::ObjectStore;
use slatedb::object_store::local::LocalFileSystem;
use uuid::Uuid;

/// SplitMix64: a fixed seed gives the same data on every run.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    pub fn uuid(&mut self) -> Uuid {
        Uuid::from_u128((u128::from(self.next()) << 64) | u128::from(self.next()))
    }
}

pub fn ctx_for(tenant: u128) -> TenantCtx {
    TenantCtx::new(
        TenantId::from_uuid(Uuid::from_u128(tenant)),
        Region::new("us-east"),
        Actor::System,
    )
}

pub fn ts(secs: i64) -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp(1_700_000_000 + secs, 0).unwrap_or_default()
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

pub fn node(rng: &mut Rng, ty: &str, i: u64) -> Node {
    Node {
        id: NodeId::from_uuid(rng.uuid()),
        ty: TypeName::new(ty),
        props: [
            (
                "title".to_owned(),
                serde_json::json!(format!("document {i} about topic {}", i % 97)),
            ),
            ("n".to_owned(), serde_json::json!(i)),
        ]
        .into_iter()
        .collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

pub async fn open_db(
    object_store: Arc<dyn ObjectStore>,
    path: &str,
    flush_ms: Option<u64>,
) -> Arc<Db> {
    let mut settings = Settings::default();
    if let Some(ms) = flush_ms {
        settings.flush_interval = Some(Duration::from_millis(ms));
    }
    Arc::new(
        Db::builder(path.to_owned(), object_store)
            .with_settings(settings)
            .build()
            .await
            .unwrap(),
    )
}

pub fn local(dir: &Path) -> Arc<dyn ObjectStore> {
    Arc::new(LocalFileSystem::new_with_prefix(dir).unwrap())
}

/// `W90_BACKEND=s3` (with W90_S3_ENDPOINT, W90_S3_BUCKET, AWS_ACCESS_KEY_ID, AWS_SECRET_ACCESS_KEY)
/// uses a bucket; anything else uses local files under `dir`. Values are never printed.
pub fn is_s3() -> bool {
    std::env::var("W90_BACKEND").is_ok_and(|b| b == "s3")
}

pub fn s3() -> Arc<dyn ObjectStore> {
    use slatedb::object_store::aws::AmazonS3Builder;
    let var = |n: &str| std::env::var(n).unwrap_or_else(|_| panic!("{n} is not set"));
    Arc::new(
        AmazonS3Builder::new()
            .with_endpoint(var("W90_S3_ENDPOINT"))
            .with_bucket_name(var("W90_S3_BUCKET"))
            .with_region("garage")
            .with_access_key_id(var("AWS_ACCESS_KEY_ID"))
            .with_secret_access_key(var("AWS_SECRET_ACCESS_KEY"))
            .with_allow_http(true)
            .build()
            .unwrap(),
    )
}

pub fn store_for(dir: &Path) -> Arc<dyn ObjectStore> {
    if is_s3() { s3() } else { local(dir) }
}

/// The database path inside the store: unique per process on a bucket.
pub fn db_path() -> String {
    if is_s3() {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        static P: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        P.get_or_init(|| format!("/w90-{n}/db")).clone()
    } else {
        "/db".to_owned()
    }
}

pub async fn open_graph(dir: &Path, flush_ms: Option<u64>) -> SlateGraph<SlateStore> {
    let db = open_db(store_for(dir), &db_path(), flush_ms).await;
    SlateGraph::new(SlateStore::from_db(db)).unwrap()
}

pub fn pct(sorted: &[Duration], p: f64) -> Duration {
    if sorted.is_empty() {
        return Duration::ZERO;
    }
    let i = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[i.min(sorted.len() - 1)]
}

pub fn fmt(d: Duration) -> String {
    let us = d.as_secs_f64() * 1e6;
    if us >= 10_000.0 {
        format!("{:.1} ms", us / 1000.0)
    } else if us >= 1000.0 {
        format!("{:.2} ms", us / 1000.0)
    } else {
        format!("{us:.0} us")
    }
}
