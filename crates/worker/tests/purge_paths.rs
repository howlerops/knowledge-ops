#![allow(clippy::unwrap_used)]
//! Spec 0068: every path that erases is purged (source, person, file, connector deletion), a
//! purge that did not run is queued again by the tick, and the state is readable.

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use common::*;
use ko_files::{PerceptionScope, Placement, Upload};
use ko_graph::PurgeStatus;
use ko_kernel::*;
use ko_store::{MemoryStore, Ref};
use ko_worker::{CANNOT_PURGE_REASON, Job, JobQueue, NewTenant, PurgeState, PurgeTick, Worker};

const NAME_MARK: &str = "ZQX-PATH-FILENAME-1";
const TEXT_MARK: &str = "ZQX-PATH-FILETEXT-2";
const CLAIM_MARK: &str = "ZQX-PATH-CLAIM-3";
const PERCEIVE_MARK: &str = "ZQX-PATH-PERCEIVE-4";
const CONN_MARK: &str = "ZQX-PATH-CONNECTOR-5";
const KEPT_NAME: &str = "kept-file-ZQX-KEPT-NAME-9";
const KEPT_CLAIM: &str = "Acme renews in May ZQX-KEPT-CLAIM-8";

const ERASED: &[&str] = &[NAME_MARK, TEXT_MARK, CLAIM_MARK, PERCEIVE_MARK, CONN_MARK];

/// Everything the store can return: every commit reachable from any branch; every version of
/// every node ever changed, read at every commit; the pairwise diffs; and text search at every
/// commit. As one string.
async fn everything(t: &T) -> String {
    let store = t.store();
    let sys = t.sys();
    let mut seen: BTreeSet<CommitId> = BTreeSet::new();
    let mut stack: Vec<CommitId> = store
        .branches(&sys)
        .await
        .unwrap()
        .into_iter()
        .map(|b| b.head)
        .collect();
    let mut commits = Vec::new();
    while let Some(id) = stack.pop() {
        if seen.insert(id.clone()) {
            let c = store.get_commit(&sys, &id).await.unwrap();
            stack.extend(c.parents.iter().cloned());
            commits.push(c);
        }
    }
    let ids: BTreeSet<NodeId> = commits
        .iter()
        .flat_map(|c| c.changed_nodes.iter().copied())
        .collect();
    let mut out = String::new();
    for c in &commits {
        out.push_str(&format!("{c:?}\n"));
        let at = Ref::Commit(c.id.clone());
        for id in &ids {
            out.push_str(&format!(
                "{:?}\n",
                store.get_node(&sys, &at, *id).await.unwrap()
            ));
        }
        for q in ["ZQX", "Acme", "payroll", "kept"] {
            out.push_str(&format!(
                "{:?}\n",
                store.search_text(&sys, &at, q, None, 100).await.unwrap()
            ));
        }
        for d in &commits {
            let to = Ref::Commit(d.id.clone());
            out.push_str(&format!(
                "{:?}\n",
                store.diff(&sys, &at, &to).await.unwrap()
            ));
        }
    }
    out
}

fn leaks(text: &str) -> Vec<&'static str> {
    ERASED
        .iter()
        .copied()
        .filter(|m| text.contains(m))
        .collect()
}

async fn run(e: &Env) {
    Worker::new(e.rt.clone()).run_until_idle(ts()).await;
    assert!(
        e.queue.dead().await.is_empty(),
        "{:?}",
        e.queue.dead().await
    );
}

fn upload(name: &str, text: &str) -> Upload {
    Upload {
        name: name.to_owned(),
        declared_mime: None,
        bytes: text.as_bytes().to_vec(),
        placement: Placement::Company,
        labels: LabelSet::empty(),
        now: ts(),
    }
}

async fn all_done(t: &T) -> bool {
    let records = t.rt.graph.erasures(&t.sys()).await.unwrap();
    !records.is_empty()
        && records
            .iter()
            .all(|r| matches!(r.purge, PurgeStatus::Done { .. }))
}

#[tokio::test]
async fn erasing_a_file_purges_its_name_metadata_claims_and_perceptions_from_history() {
    let e = env();
    let t = e.tenant("acme-co").await;
    let ctx = t.admin_ctx();
    let files = t.rt.files().unwrap();

    // A file that stays, with its own claim.
    let kept =
        t.rt.upload_file(&ctx, upload(KEPT_NAME, "Acme renews in May."))
            .await
            .unwrap()
            .item;
    e.script_ok(extraction(vec![acme_claim(
        "renewal", "May", KEPT_CLAIM, 1,
    )]));
    run(&e).await;

    // The file that goes: a name, a text and a claim drawn from it, and a perception.
    let name = format!("payroll-{NAME_MARK}.txt");
    let up =
        t.rt.upload_file(
            &ctx,
            upload(&name, &format!("Acme pays net 30 {TEXT_MARK}")),
        )
        .await
        .unwrap()
        .item;
    e.script_ok(extraction(vec![acme_claim(
        "payment_terms",
        "net30",
        &format!("Acme pays net 30 {CLAIM_MARK}"),
        1,
    )]));
    run(&e).await;
    files
        .perceive(
            &ctx,
            up.id,
            &format!("this price list is wrong {PERCEIVE_MARK}"),
            PerceptionScope::Item,
            ts(),
        )
        .await
        .unwrap();
    run(&e).await;
    let before = everything(&t).await;
    for m in [NAME_MARK, CLAIM_MARK, PERCEIVE_MARK] {
        assert!(before.contains(m), "the fixture should hold {m}");
    }

    let erased = t.rt.erase_file(&ctx, up.id, ts()).await.unwrap();
    assert!(
        erased.sources_erased >= 2,
        "text source and perception source"
    );
    // The erasure alone leaves the old text in stored history: that is what the purge is for.
    assert!(!leaks(&everything(&t).await).is_empty());
    // The file's own commit is visible to the purge as an erasure of kind `file`, besides the
    // erasure commits of its sources.
    let records = t.rt.graph.erasures(&t.sys()).await.unwrap();
    assert!(
        records.iter().any(
            |r| r.origin == ko_graph::ErasureOrigin::File(up.id.into()) && r.sources.is_empty()
        )
    );
    assert!(
        records
            .iter()
            .filter(|r| matches!(r.origin, ko_graph::ErasureOrigin::File(_)))
            .count()
            >= 3
    );
    assert!(records.iter().all(|r| r.purge == PurgeStatus::Pending));

    run(&e).await;
    assert!(
        all_done(&t).await,
        "{:?}",
        t.rt.graph.erasures(&t.sys()).await
    );
    let after = everything(&t).await;
    assert!(
        leaks(&after).is_empty(),
        "text remains: {:?}",
        leaks(&after)
    );
    // The other file and its claim are untouched, in history and at the head.
    assert!(after.contains(KEPT_NAME));
    assert!(after.contains(KEPT_CLAIM));
    let still = files.get(&ctx, kept.id).await.unwrap();
    assert_eq!(still.title, KEPT_NAME);
    assert!(
        t.claims()
            .await
            .iter()
            .any(|c| c.value.statement == KEPT_CLAIM)
    );
    // The erased file is gone at the head too.
    assert!(files.get(&ctx, up.id).await.is_err());

    // Idempotent: no more commits.
    let head = t.store().resolve(&t.sys(), &Ref::main()).await.unwrap();
    e.queue
        .enqueue(Job::PurgeErased { tenant: t.id() })
        .await
        .unwrap();
    run(&e).await;
    assert_eq!(
        t.store().resolve(&t.sys(), &Ref::main()).await.unwrap(),
        head
    );
}

#[tokio::test]
async fn an_erase_file_with_nothing_extracted_still_purges_the_name() {
    // No text source exists, so the only commit of the erasure is the file's own.
    let e = env();
    let t = e.tenant("acme-co").await;
    let ctx = t.admin_ctx();
    let name = format!("payroll-{NAME_MARK}.bin");
    // Unreadable bytes: no text is extracted, so no source is made.
    let up =
        t.rt.upload_file(
            &ctx,
            Upload {
                name: name.clone(),
                declared_mime: None,
                bytes: vec![0, 1, 2, 3, 0, 255, 254],
                placement: Placement::Company,
                labels: LabelSet::empty(),
                now: ts(),
            },
        )
        .await
        .unwrap()
        .item;
    run(&e).await;
    assert!(everything(&t).await.contains(NAME_MARK));
    let erased = t.rt.erase_file(&ctx, up.id, ts()).await.unwrap();
    assert_eq!(erased.sources_erased, 0);
    assert_eq!(erased.commits.len(), 1);
    assert!(everything(&t).await.contains(NAME_MARK));
    run(&e).await;
    assert!(all_done(&t).await);
    assert!(leaks(&everything(&t).await).is_empty());
}

#[tokio::test]
async fn a_connector_deletion_erases_the_claims_and_is_purged() {
    let doc = {
        let mut i = item("i0", &format!("Acme pays net 30 {CONN_MARK}"));
        i.title = Some("issue i0".to_owned());
        i
    };
    let mut gone = item("i0", "");
    gone.deleted = true;
    let conn = PagedConnector::new(vec![
        ko_connectors::Page {
            items: vec![doc],
            next_cursor: Some("1".to_owned()),
            // One sync job reads up to ten pages: stop here so the ingest runs before the
            // deletion is read.
            done: true,
        },
        ko_connectors::Page {
            items: vec![gone],
            next_cursor: Some("2".to_owned()),
            done: true,
        },
    ]);
    let e = env_with(Setup {
        connectors: vec![conn],
        ..Setup::default()
    });
    let t = e.tenant("acme-co").await;
    e.script_ok(extraction(vec![acme_claim(
        "payment_terms",
        "net30",
        &format!("Acme pays net 30 {CONN_MARK}"),
        1,
    )]));
    let sync = || Job::Sync {
        tenant: t.id(),
        connector: "scripted".to_owned(),
    };
    // First the item: sync, then the ingest it queues.
    e.queue.enqueue(sync()).await.unwrap();
    run(&e).await;
    let first = t.all::<Claim>().await;
    assert_eq!(first.len(), 1, "one claim was extracted");
    assert!(everything(&t).await.contains(CONN_MARK));
    assert_eq!(first[0].value.status, ClaimStatus::Active);
    // Then the deletion at the source: the sync erases, the settle and the purge follow.
    e.queue.enqueue(sync()).await.unwrap();
    run(&e).await;

    let claims = t.claims().await;
    assert_eq!(claims.len(), 1);
    assert_eq!(claims[0].value.statement, ERASED_STATEMENT);
    assert_eq!(claims[0].value.status, ClaimStatus::Retracted);
    let records = t.rt.graph.erasures(&t.sys()).await.unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].origin, ko_graph::ErasureOrigin::Connector);
    assert!(all_done(&t).await);
    let text = everything(&t).await;
    assert!(leaks(&text).is_empty(), "text remains: {:?}", leaks(&text));
    let sync = e.rt.last_sync(t.id(), "scripted").unwrap();
    assert_eq!(sync.shredded, 1);
}

const ERASED_STATEMENT: &str = ko_graph::ERASED_STATEMENT;

#[tokio::test]
async fn a_source_and_a_person_are_erasures_of_their_own_kind() {
    let e = env();
    let t = e.tenant("acme-co").await;
    let bob = t.add_person("Bob", &[]).await;
    let direct = t.source("direct text", None).await;
    let by_bob = t.source("bob text", Some(bob)).await;
    t.rt.erase_source(&t.admin_ctx(), direct, ts())
        .await
        .unwrap();
    t.rt.erase_person(&t.admin_ctx(), bob, ts()).await.unwrap();
    run(&e).await;
    let records = t.rt.graph.erasures(&t.sys()).await.unwrap();
    let kinds: Vec<(&str, Vec<SourceId>)> = records
        .iter()
        .map(|r| (r.origin.kind(), r.sources.clone()))
        .collect();
    assert_eq!(
        kinds,
        vec![("source", vec![direct]), ("person", vec![by_bob])]
    );
    assert!(all_done(&t).await);
    let entries = t.rt.erasure_entries(ts()).await.unwrap();
    // Newest first.
    assert_eq!(entries[0].kind, "person");
    assert_eq!(entries[1].kind, "source");
    assert!(entries.iter().all(|e| e.purge.state == PurgeState::Done));
    assert!(entries.iter().all(|e| e.purge.purged_at.is_some()));
}

#[tokio::test]
async fn the_tick_queues_a_purge_for_an_erasure_pending_over_an_hour_and_not_twice() {
    let e = env();
    let t = e.tenant("acme-co").await;
    // An erasure with no job behind it (as if its purge job had failed for good).
    let src = t.source("some text", None).await;
    t.rt.graph
        .erase_source(&t.admin_ctx(), src, ts())
        .await
        .unwrap();
    // Drop the settle nobody queued; the queue is empty.
    assert_eq!(e.queue.pending().await, 0);

    assert_eq!(t.rt.purge_tick(ts()).await.unwrap(), PurgeTick::Nothing);
    assert_eq!(
        t.rt.purge_tick(ts() + Duration::minutes(59)).await.unwrap(),
        PurgeTick::Nothing
    );
    assert_eq!(e.queue.pending().await, 0);

    let later = ts() + Duration::minutes(61);
    assert_eq!(t.rt.purge_tick(later).await.unwrap(), PurgeTick::Queued);
    assert_eq!(e.queue.pending().await, 1);
    // A purge job is waiting: not queued again.
    assert_eq!(t.rt.purge_tick(later).await.unwrap(), PurgeTick::Nothing);
    assert_eq!(e.queue.pending().await, 1);

    // The Tick job does it too.
    run(&e).await;
    assert!(all_done(&t).await);
    assert_eq!(t.rt.purge_tick(later).await.unwrap(), PurgeTick::Nothing);
    assert_eq!(e.queue.pending().await, 0);

    // A purge that failed for good (dead-lettered) is queued again by the next erasure's tick.
    let src2 = t.source("more text", None).await;
    t.rt.graph
        .erase_source(&t.admin_ctx(), src2, ts())
        .await
        .unwrap();
    e.queue.enqueue(Job::Tick { tenant: t.id() }).await.unwrap();
    // Not yet an hour old at `ts()`: the Tick job (which runs at `ts()`) queues nothing.
    run(&e).await;
    assert!(!all_done(&t).await);
    let worker = Worker::new(e.rt.clone());
    e.queue.enqueue(Job::Tick { tenant: t.id() }).await.unwrap();
    worker.run_until_idle(later).await;
    assert!(e.queue.dead().await.is_empty());
    assert!(all_done(&t).await);
}

#[tokio::test]
async fn a_store_that_cannot_purge_is_not_retried_and_the_state_says_why() {
    let e = env();
    let rt = e.runtime_over(Arc::new(NoPurge(MemoryStore::new())), Setup::default());
    let admin = admin_person("Ada");
    let admin_id = admin.id;
    let tenant = rt
        .provision(
            NewTenant {
                slug: "acme-co".to_owned(),
                name: "acme-co".to_owned(),
                region: Region::new("us-east"),
                domains: vec!["acme-co.example".to_owned()],
                regulated: false,
                admin,
            },
            ts(),
        )
        .await
        .unwrap();
    let t = T {
        rt: rt.tenant(tenant.id).await.unwrap(),
        admin: admin_id,
    };
    let src = t.source("some text ZQX-NOPURGE", None).await;
    t.rt.erase_source(&t.admin_ctx(), src, ts()).await.unwrap();
    Worker::new(rt.clone()).run_until_idle(ts()).await;
    assert!(e.queue.dead().await.is_empty());

    // Pending, with the reason, and never silently done.
    let info =
        t.rt.purge_info(
            &[t.rt
                .graph
                .erasure_commit(&t.sys(), src)
                .await
                .unwrap()
                .unwrap()],
            ts(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(info.state, PurgeState::Pending);
    assert_eq!(info.reason.as_deref(), Some(CANNOT_PURGE_REASON));
    assert_eq!(info.purged_at, None);

    // The tick logs it and queues nothing, however long it has waited.
    let much_later = ts() + Duration::days(3);
    assert_eq!(
        t.rt.purge_tick(much_later).await.unwrap(),
        PurgeTick::Unsupported
    );
    assert_eq!(e.queue.pending().await, 0);
    // Past the deadline it is overdue, still with the reason.
    let overdue =
        t.rt.purge_info(
            &[t.rt
                .graph
                .erasure_commit(&t.sys(), src)
                .await
                .unwrap()
                .unwrap()],
            ts() + Duration::days(31),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(overdue.state, PurgeState::Overdue);
    assert_eq!(overdue.reason.as_deref(), Some(CANNOT_PURGE_REASON));
}

#[tokio::test]
async fn the_deadline_follows_the_setting_and_a_pending_purge_is_overdue_after_it() {
    let e = env();
    let rt = e.runtime(Setup::default()).with_erasure_purge_days(7);
    assert_eq!(rt.erasure_purge_days(), 7);
    assert_eq!(e.runtime(Setup::default()).erasure_purge_days(), 30);
    assert_eq!(
        e.runtime(Setup::default())
            .with_erasure_purge_days(0)
            .erasure_purge_days(),
        1
    );
    assert_eq!(
        e.runtime(Setup::default())
            .with_erasure_purge_days(9999)
            .erasure_purge_days(),
        365
    );
    let admin = admin_person("Ada");
    let admin_id = admin.id;
    let tenant = rt
        .provision(
            NewTenant {
                slug: "acme-co".to_owned(),
                name: "acme-co".to_owned(),
                region: Region::new("us-east"),
                domains: vec!["acme-co.example".to_owned()],
                regulated: false,
                admin,
            },
            ts(),
        )
        .await
        .unwrap();
    let t = T {
        rt: rt.tenant(tenant.id).await.unwrap(),
        admin: admin_id,
    };
    assert_eq!(t.rt.erasure_purge_days(), 7);
    let src = t.source("text", None).await;
    t.rt.graph
        .erase_source(&t.admin_ctx(), src, ts())
        .await
        .unwrap();
    let commit =
        t.rt.graph
            .erasure_commit(&t.sys(), src)
            .await
            .unwrap()
            .unwrap();
    let at = |d: i64| -> DateTime<Utc> { ts() + Duration::days(d) };
    let info =
        t.rt.purge_info(std::slice::from_ref(&commit), at(6))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(info.state, PurgeState::Pending);
    assert_eq!(info.erased_at, ts());
    assert_eq!(info.due_at, at(7));
    assert_eq!(info.reason, None);
    assert_eq!(
        t.rt.purge_info(std::slice::from_ref(&commit), at(8))
            .await
            .unwrap()
            .unwrap()
            .state,
        PurgeState::Overdue
    );
    // Once purged: done, with the time, and no longer overdue however late it is read.
    Worker::new(rt.clone()).run_until_idle(at(2)).await;
    e.queue
        .enqueue(Job::PurgeErased { tenant: t.id() })
        .await
        .unwrap();
    Worker::new(rt.clone()).run_until_idle(at(2)).await;
    let done = t.rt.purge_info(&[commit], at(40)).await.unwrap().unwrap();
    assert_eq!(done.state, PurgeState::Done);
    assert_eq!(done.purged_at, Some(at(2)));
}
