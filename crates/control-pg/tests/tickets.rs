#![allow(clippy::unwrap_used)]

mod common;
use common::TestDb;

use std::sync::Arc;
use std::time::Duration;

use chrono::{TimeZone, Utc};
use ko_auth::ManualClock;
use ko_control_pg::{MAX_TICKETS, PgTickets, TICKET_TTL};
use ko_kernel::{PersonId, TenantId};
use sqlx::Row;
use uuid::Uuid;

fn clock() -> ManualClock {
    ManualClock::new(Utc.with_ymd_and_hms(2026, 6, 1, 12, 0, 0).unwrap())
}

fn secs(n: u64) -> chrono::Duration {
    chrono::Duration::from_std(Duration::from_secs(n)).unwrap()
}

#[tokio::test]
async fn a_ticket_redeems_once_across_two_stores_and_expires() {
    let Some(db) = TestDb::migrated("a_ticket_redeems_once_across_two_stores_and_expires").await
    else {
        return;
    };
    let clock = clock();
    // Two stores on two separate pools: two server processes on one database.
    let a = PgTickets::with_clock(db.pool.clone(), Arc::new(clock.clone()));
    let b = PgTickets::with_clock(db.reconnect().await, Arc::new(clock.clone()));
    let (tenant, person, item) = (TenantId::new(), PersonId::new(), Uuid::new_v4());

    // Issued by one, redeemed by the other, once.
    let ticket = a.issue(tenant, person, item).await.unwrap().unwrap();
    assert_eq!(b.take(&ticket, item).await.unwrap(), Some((tenant, person)));
    assert_eq!(b.take(&ticket, item).await.unwrap(), None, "single use");
    assert_eq!(
        a.take(&ticket, item).await.unwrap(),
        None,
        "on either store"
    );

    // A ticket is for its own file; a try for another file spends it.
    let ticket = a.issue(tenant, person, item).await.unwrap().unwrap();
    assert_eq!(b.take(&ticket, Uuid::new_v4()).await.unwrap(), None);
    assert_eq!(a.take(&ticket, item).await.unwrap(), None);

    // A made-up ticket is nothing.
    assert_eq!(b.take("guess", item).await.unwrap(), None);

    // Expiry: good just before the lifetime ends, spent just after, on the other store.
    let late = a.issue(tenant, person, item).await.unwrap().unwrap();
    let last = a.issue(tenant, person, item).await.unwrap().unwrap();
    clock.advance(chrono::Duration::from_std(TICKET_TTL).unwrap() - secs(1));
    assert!(b.take(&last, item).await.unwrap().is_some());
    clock.advance(secs(2));
    assert_eq!(b.take(&late, item).await.unwrap(), None, "expired");
    assert_eq!(a.take(&late, item).await.unwrap(), None, "and gone");
    db.cleanup().await;
}

#[tokio::test]
async fn a_ticket_raced_by_many_redeems_once() {
    let Some(db) = TestDb::migrated("a_ticket_raced_by_many_redeems_once").await else {
        return;
    };
    let clock: Arc<ManualClock> = Arc::new(clock());
    let stores = [
        PgTickets::with_clock(db.pool.clone(), clock.clone()),
        PgTickets::with_clock(db.reconnect().await, clock.clone()),
    ];
    let (tenant, person, item) = (TenantId::new(), PersonId::new(), Uuid::new_v4());
    let ticket = stores[0]
        .issue(tenant, person, item)
        .await
        .unwrap()
        .unwrap();
    let mut tasks = Vec::new();
    for n in 0..24 {
        let store = stores[n % 2].clone();
        let ticket = ticket.clone();
        tasks.push(tokio::spawn(async move {
            store.take(&ticket, item).await.unwrap()
        }));
    }
    let mut won = 0;
    for t in tasks {
        if t.await.unwrap().is_some() {
            won += 1;
        }
    }
    assert_eq!(won, 1, "exactly one redemption wins");
    db.cleanup().await;
}

#[tokio::test]
async fn the_table_of_open_tickets_is_bounded_and_expired_ones_make_room() {
    let Some(db) =
        TestDb::migrated("the_table_of_open_tickets_is_bounded_and_expired_ones_make_room").await
    else {
        return;
    };
    let clock = clock();
    let store = PgTickets::with_clock(db.pool.clone(), Arc::new(clock.clone()));
    let (tenant, person, item) = (TenantId::new(), PersonId::new(), Uuid::new_v4());
    // Fill the table to its bound in one statement (distinct 32-byte digests).
    sqlx::query(
        "INSERT INTO download_tickets (digest, tenant_id, person_id, item_id, created_at, expires_at)
         SELECT decode(md5(i::text) || md5(i::text), 'hex'), $1, $2, $3, $4, $5
         FROM generate_series(1, $6::int) AS i",
    )
    .bind(tenant.as_uuid())
    .bind(person.as_uuid())
    .bind(item)
    .bind(ko_auth::Clock::now(&clock))
    .bind(ko_auth::Clock::now(&clock) + secs(60))
    .bind(MAX_TICKETS as i32)
    .execute(&db.pool)
    .await
    .unwrap();
    assert!(store.issue(tenant, person, item).await.unwrap().is_none());
    clock.advance(secs(61));
    assert!(store.issue(tenant, person, item).await.unwrap().is_some());
    db.cleanup().await;
}

#[tokio::test]
async fn only_the_hash_of_a_ticket_is_stored() {
    let Some(db) = TestDb::migrated("only_the_hash_of_a_ticket_is_stored").await else {
        return;
    };
    let store = PgTickets::new(db.pool.clone());
    let (tenant, person, item) = (TenantId::new(), PersonId::new(), Uuid::new_v4());
    let ticket = store.issue(tenant, person, item).await.unwrap().unwrap();

    // Every column of every row, as text: the ticket is nowhere in it.
    let rows = sqlx::query(
        "SELECT t::text AS row, encode(digest, 'hex') AS digest FROM download_tickets t",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 1);
    let whole: String = rows[0].get("row");
    assert!(!whole.contains(&ticket), "the ticket itself is stored");
    // The key is the SHA-256 of the ticket, as hex.
    let expected = {
        use sha2::{Digest, Sha256};
        Sha256::digest(ticket.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    let stored: String = rows[0].get("digest");
    assert_eq!(stored, expected);
    // And the hash is not a way in: it is not itself a ticket.
    assert_eq!(store.take(&stored, item).await.unwrap(), None);
    assert!(store.take(&ticket, item).await.unwrap().is_some());
    db.cleanup().await;
}
