//! Spec 0075: queued work is drained on a timer, without a request.
#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use ko_worker::{Job, JobQueue};

#[tokio::test]
async fn queued_work_is_drained_without_a_request() {
    // `worker_inline` is off: no request will ever run the queue.
    let world = World::with_options(WorldOptions {
        manual_worker: true,
        ..WorldOptions::default()
    });
    let tenant = world.tenant("acme").await.tenant;
    let queue = world.rt.queue().clone();
    queue.enqueue(Job::FindGaps { tenant }).await.unwrap();
    queue.enqueue(Job::FindGaps { tenant }).await.unwrap();
    assert_eq!(queue.pending().await, 2);

    // The drain waits for its tick (an explicit send, no clock) and runs when it comes.
    let (ticks, rx) = tokio::sync::mpsc::channel(1);
    let drain = tokio::spawn(ko_api::drain_on(world.rt.clone(), rx));
    ticks.send(()).await.unwrap();
    drop(ticks);
    drain.await.unwrap();

    assert_eq!(queue.pending().await, 0);
    assert!(queue.unfinished().await.is_empty());
    assert!(queue.dead().await.is_empty());
}

#[tokio::test(start_paused = true)]
async fn the_background_drain_ticks_on_its_interval() {
    let world = World::with_options(WorldOptions {
        manual_worker: true,
        ..WorldOptions::default()
    });
    let tenant = world.tenant("acme").await.tenant;
    let queue = world.rt.queue().clone();
    let handle = ko_api::spawn_drain(world.rt.clone(), std::time::Duration::from_secs(5));
    queue.enqueue(Job::FindGaps { tenant }).await.unwrap();
    // Paused time moves only when the test waits: five virtual seconds, no real ones.
    tokio::time::sleep(std::time::Duration::from_secs(6)).await;
    tokio::task::yield_now().await;
    for _ in 0..50 {
        if queue.unfinished().await.is_empty() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(queue.unfinished().await.is_empty());
    handle.abort();
}
