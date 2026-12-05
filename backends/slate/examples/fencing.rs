//! Two SlateDB writers on one path (W90_BACKEND=s3 for the bucket, otherwise local files): does the
//! older writer get fenced? Also probes the object store's conditional puts directly.
//! Prints results only; credentials are never printed.
#![allow(clippy::unwrap_used)]
mod common;

use std::sync::Arc;

use common::*;
use slatedb::Db;
use slatedb::object_store::{
    ObjectStore, ObjectStoreExt, PutMode, PutOptions, PutPayload, path::Path as OPath,
};

#[tokio::main]
async fn main() {
    let dir = tempfile::tempdir().unwrap();
    let store: Arc<dyn ObjectStore> = store_for(dir.path());
    println!(
        "backend: {}",
        if is_s3() {
            "S3 API (Garage v1.0.1)"
        } else {
            "local files"
        }
    );

    // 1. Conditional put probe.
    let key = OPath::from(format!("w90-probe-{}/k", std::process::id()));
    let first = store
        .put_opts(
            &key,
            PutPayload::from("one"),
            PutOptions {
                mode: PutMode::Create,
                ..Default::default()
            },
        )
        .await;
    let second = store
        .put_opts(
            &key,
            PutPayload::from("two"),
            PutOptions {
                mode: PutMode::Create,
                ..Default::default()
            },
        )
        .await;
    println!(
        "put-if-absent: first {}; second (key exists) {}",
        if first.is_ok() { "ok" } else { "err" },
        match &second {
            Ok(_) => "ACCEPTED (not enforced)".to_owned(),
            Err(e) => format!(
                "rejected ({})",
                e.to_string().chars().take(60).collect::<String>()
            ),
        }
    );
    let etag = store.head(&key).await.map(|m| m.e_tag).ok().flatten();
    let upd = store
        .put_opts(
            &key,
            PutPayload::from("three"),
            PutOptions {
                mode: PutMode::Update(slatedb::object_store::UpdateVersion {
                    e_tag: Some("\"stale\"".into()),
                    version: None,
                }),
                ..Default::default()
            },
        )
        .await;
    println!(
        "put-if-match with a wrong etag (etag present: {}): {}",
        etag.is_some(),
        match &upd {
            Ok(_) => "ACCEPTED (not enforced)".to_owned(),
            Err(e) => format!(
                "rejected ({})",
                e.to_string().chars().take(60).collect::<String>()
            ),
        }
    );
    store.delete(&key).await.ok();

    // 2. Two writers.
    let path = db_path();
    let a = Db::builder(path.clone(), Arc::clone(&store))
        .build()
        .await
        .unwrap();
    a.put(b"k", b"from-a").await.unwrap();
    let b = Db::builder(path.clone(), Arc::clone(&store))
        .build()
        .await
        .unwrap();
    let wa = a.put(b"k", b"a-again").await;
    println!(
        "older writer's write after a newer writer opened: {}",
        match &wa {
            Ok(_) => "ACCEPTED (not fenced)".to_owned(),
            Err(e) => format!(
                "failed: {}",
                e.to_string().chars().take(100).collect::<String>()
            ),
        }
    );
    let wb = b.put(b"k", b"from-b").await;
    println!(
        "newer writer's write: {}",
        if wb.is_ok() { "ok" } else { "failed" }
    );
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let wa2 = a.put(b"k2", b"a-late").await;
    println!(
        "older writer's second write 500 ms later: {}",
        match &wa2 {
            Ok(_) => "ACCEPTED (not fenced)".to_owned(),
            Err(e) => format!(
                "failed: {}",
                e.to_string().chars().take(100).collect::<String>()
            ),
        }
    );
    let wb2 = b.put(b"k3", b"b-later").await;
    println!(
        "newer writer's second write: {}",
        if wb2.is_ok() { "ok" } else { "failed" }
    );
    let got = b
        .get(b"k")
        .await
        .unwrap()
        .map(|v| String::from_utf8_lossy(&v).into_owned());
    println!("value seen by the newer writer: {got:?}");
    let _ = b.close().await;
    let _ = a.close().await;
    let c = Db::builder(path, Arc::clone(&store)).build().await.unwrap();
    for k in ["k", "k2", "k3"] {
        let v = c
            .get(k.as_bytes())
            .await
            .unwrap()
            .map(|v| String::from_utf8_lossy(&v).into_owned());
        println!("a third open sees {k} = {v:?}");
    }
    let _ = c.close().await;
}
