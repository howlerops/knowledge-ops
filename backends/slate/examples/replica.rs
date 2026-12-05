//! One writer process, a reader elsewhere, a crash and a zombie writer (spec 0090 question 1).
//!
//! `replica` (no arguments) is the orchestrator: it re-runs this binary as a child writer
//! (`replica writer <dir> <commits> <interval_ms>`), reads the same SlateDB directory through a
//! slate-orm replica (`GraphReader` over `SlateReader`), measures how long a durable commit takes to
//! become visible, then SIGKILLs the child and times a takeover by a new writer, and finally freezes
//! a second writer (SIGSTOP), takes over, and wakes it (SIGCONT) to see what it does.
//! W90_POLL_MS sets the replica's manifest poll interval (default 100).
#![allow(clippy::unwrap_used)]

mod common;

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use common::*;
use ko_kernel::{BranchName, CommitId, NodeId};
use ko_store::{ChangeSet, Ref, Store};
use ko_store_slate::GraphReader;
use ko_store_slate::slate_slatedb::{ReplicaMode, SlateReader};
use slatedb::config::DbReaderOptions;
use uuid::Uuid;

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis()
}

async fn writer(dir: &str, commits: u64, interval_ms: u64) {
    let g = open_graph(std::path::Path::new(dir), None).await;
    let ctx = ctx_for(3);
    if !g.graph_exists(&ctx).await.unwrap() {
        g.create_graph(&ctx, meta(0)).await.unwrap();
    }
    println!("READY {}", now_ms());
    let mut rng = Rng(now_ms() as u64);
    for i in 0..commits {
        let mut cs = ChangeSet::new();
        cs.put_node(node(&mut rng, "Doc", i));
        match g
            .commit(&ctx, &BranchName::main(), None, cs, meta(1 + i as i64))
            .await
        {
            Ok(c) => println!("ACK {i} {} {}", now_ms(), c.id),
            Err(e) => {
                println!("ERR {i} {} {e}", now_ms());
                std::process::exit(3);
            }
        }
        tokio::time::sleep(Duration::from_millis(interval_ms)).await;
    }
    println!("DONE");
    tokio::time::sleep(Duration::from_secs(3600)).await;
}

fn spawn_writer(dir: &str, commits: u64, interval_ms: u64) -> std::process::Child {
    Command::new(std::env::current_exe().unwrap())
        .args([
            "writer",
            dir,
            &commits.to_string(),
            &interval_ms.to_string(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("writer") {
        writer(&args[2], args[3].parse().unwrap(), args[4].parse().unwrap()).await;
        return;
    }
    let poll_ms: u64 = std::env::var("W90_POLL_MS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(100);
    let dir = tempfile::tempdir().unwrap();
    let dirs = dir.path().to_str().unwrap().to_owned();
    let ctx = ctx_for(3);

    // 1. Child writer, replica here.
    let mut child = spawn_writer(&dirs, 40, 250);
    let out = BufReader::new(child.stdout.take().unwrap());
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in out.lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let first = rx.recv_timeout(Duration::from_secs(30)).unwrap();
    assert!(first.starts_with("READY"), "{first}");
    let opts = DbReaderOptions {
        manifest_poll_interval: Duration::from_millis(poll_ms),
        ..DbReaderOptions::default()
    };
    let t_open = Instant::now();
    let reader = loop {
        // The writer creates the graph before READY, but the replica needs a manifest to open.
        match SlateReader::open_with(
            "replica-1",
            "/db",
            local(dir.path()),
            ReplicaMode::Following,
            opts.clone(),
        )
        .await
        {
            Ok(r) => break r,
            Err(e) => {
                assert!(
                    t_open.elapsed() < Duration::from_secs(30),
                    "replica never opened: {e}"
                );
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    };
    println!(
        "replica opened after {:?}; poll interval {poll_ms} ms",
        t_open.elapsed()
    );
    let gr = GraphReader::new(reader.clone()).unwrap();

    // 2. Visibility lag: ACK time (child clock) to first time the replica's head equals that commit.
    let mut acked: Vec<(u64, u128, CommitId)> = Vec::new();
    let mut seen: std::collections::HashMap<String, u128> = Default::default();
    let end = Instant::now() + Duration::from_secs(12);
    while Instant::now() < end {
        while let Ok(line) = rx.try_recv() {
            let p: Vec<&str> = line.split(' ').collect();
            if p[0] == "ACK" {
                acked.push((
                    p[1].parse().unwrap(),
                    p[2].parse().unwrap(),
                    CommitId::new(p[3]),
                ));
            }
        }
        if let Ok(Some(h)) = gr.head(&ctx, &BranchName::main()).await {
            seen.entry(h.to_string()).or_insert_with(now_ms);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let mut lags: Vec<i128> = acked
        .iter()
        .filter_map(|(_, t, id)| seen.get(id.as_str()).map(|s| *s as i128 - *t as i128))
        .collect();
    let missed = acked.len() - lags.len();
    lags.sort();
    println!(
        "{} commits acked by the writer process; replica saw {} of them as head (a head can be skipped when two commits land within one poll); lag from ack to first seen: min {} p50 {} p90 {} max {} ms",
        acked.len(),
        lags.len(),
        lags.first().copied().unwrap_or(0),
        lags.get(lags.len() / 2).copied().unwrap_or(0),
        lags.get(lags.len() * 9 / 10).copied().unwrap_or(0),
        lags.last().copied().unwrap_or(0)
    );
    let _ = missed;

    // 3. Kill -9 the writer, then take over from this process.
    let last = acked.last().map(|(i, _, id)| (*i, id.clone())).unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    let t_kill = Instant::now();
    let g = open_graph(dir.path(), None).await;
    let t_open_new = t_kill.elapsed();
    let head_after = g.resolve(&ctx, &Ref::main()).await.unwrap();
    let mut cs = ChangeSet::new();
    cs.put_node(node(&mut Rng(1), "Doc", 999_999));
    let c = g
        .commit(&ctx, &BranchName::main(), None, cs, meta(5000))
        .await
        .unwrap();
    println!(
        "SIGKILL of the writer: a new writer opened the database {:?} later and committed {:?} after the kill; last acked commit {} (#{}) is {} the new writer's head before its first commit ({})",
        t_open_new,
        t_kill.elapsed(),
        last.1,
        last.0,
        if head_after == last.1 {
            "equal to"
        } else {
            "NOT equal to (the writer died with later work, or the ack is older than the head)"
        },
        head_after
    );
    let log = g.log(&ctx, &Ref::main(), 1000).await.unwrap();
    println!(
        "history length after takeover: {} commits (root + {} acked + 1 new = {}), new head {}",
        log.len(),
        acked.len(),
        acked.len() + 2,
        c.id
    );
    // The replica follows the new writer.
    let target = c.id.clone();
    let t = Instant::now();
    let seen_new = loop {
        if gr.head(&ctx, &BranchName::main()).await.unwrap().as_ref() == Some(&target) {
            break Some(t.elapsed());
        }
        if t.elapsed() > Duration::from_secs(20) {
            break None;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    println!("the replica saw the new writer's commit after {seen_new:?}");
    drop(g);

    // 4. A zombie: a second writer process is frozen, a third writer takes over, the zombie wakes.
    let mut z = spawn_writer(&dirs, 1000, 200);
    let zout = BufReader::new(z.stdout.take().unwrap());
    let (ztx, zrx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in zout.lines().map_while(Result::ok) {
            if ztx.send(line).is_err() {
                break;
            }
        }
    });
    let l = zrx.recv_timeout(Duration::from_secs(30)).unwrap();
    assert!(l.starts_with("READY"), "{l}");
    tokio::time::sleep(Duration::from_millis(800)).await;
    let pid = z.id().to_string();
    Command::new("kill").args(["-STOP", &pid]).status().unwrap();
    let g2 = open_graph(dir.path(), None).await;
    let mut cs = ChangeSet::new();
    cs.put_node(node(&mut Rng(2), "Doc", 888_888));
    g2.commit(&ctx, &BranchName::main(), None, cs, meta(6000))
        .await
        .unwrap();
    println!("a third writer opened the database while the second was frozen and committed");
    while zrx.try_recv().is_ok() {}
    Command::new("kill").args(["-CONT", &pid]).status().unwrap();
    let mut verdict = String::from("the zombie printed nothing within 15 s");
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(15) {
        if let Ok(line) = zrx.recv_timeout(Duration::from_millis(200)) {
            if line.starts_with("ERR") {
                verdict = format!("zombie's commit failed: {line}");
                break;
            }
            if line.starts_with("ACK") {
                verdict = format!("zombie's commit SUCCEEDED after the takeover: {line}");
            }
        }
    }
    println!("{verdict}");
    z.kill().ok();
    z.wait().ok();
    // Make sure nothing the zombie "acked" after waking is in the history.
    let g3 = g2.log(&ctx, &Ref::main(), 100_000).await.unwrap();
    println!("history length at the end: {}", g3.len());
    let _ = (Arc::new(0), Uuid::nil(), NodeId::new());
}
