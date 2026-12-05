#![allow(clippy::unwrap_used)]

mod common;
use common::TestDb;

use std::sync::Arc;

use chrono::{DateTime, Duration};
use ko_auth::{ManualClock, MemorySessions, SessionConfig, SessionId, SessionStore};
use ko_control_pg::PgSessions;
use ko_kernel::{PersonId, TenantId};
use sqlx::Row;

fn clock() -> ManualClock {
    ManualClock::new(DateTime::from_timestamp(1_800_000_000, 0).unwrap())
}

// crates/auth/tests/session.rs, as scenarios over any store.

async fn create_get_revoke(store: &dyn SessionStore, _clock: &ManualClock) {
    let (t, p) = (TenantId::new(), PersonId::new());
    let id = store.create(t, p).await.unwrap();
    let s = store.get(&id).await.unwrap().unwrap();
    assert_eq!((s.tenant, s.person), (t, p));
    assert_eq!(s.expires_at - s.created_at, Duration::days(7));
    assert!(store.revoke(&id).await.unwrap());
    assert!(store.get(&id).await.unwrap().is_none());
    assert!(!store.revoke(&id).await.unwrap());
    // An id never issued.
    let other = SessionId::parse(&"a".repeat(43)).unwrap();
    assert!(store.get(&other).await.unwrap().is_none());
}

async fn idle_and_absolute(store: &dyn SessionStore, clock: &ManualClock) {
    let id = store
        .create(TenantId::new(), PersonId::new())
        .await
        .unwrap();
    clock.advance(Duration::hours(12) - Duration::seconds(1));
    assert!(store.get(&id).await.unwrap().is_some());
    // Active every 11 hours stays alive past 12 hours in total.
    for _ in 0..3 {
        clock.advance(Duration::hours(11));
        assert!(store.get(&id).await.unwrap().is_some());
    }
    clock.advance(Duration::hours(12));
    assert!(store.get(&id).await.unwrap().is_none());

    // Absolute lifetime, however active: 27 * 6 h = 6 d 18 h, then up to the last second.
    let id = store
        .create(TenantId::new(), PersonId::new())
        .await
        .unwrap();
    for _ in 0..27 {
        clock.advance(Duration::hours(6));
        assert!(store.get(&id).await.unwrap().is_some());
    }
    clock.advance(Duration::hours(5) + Duration::minutes(59) + Duration::seconds(59));
    assert!(store.get(&id).await.unwrap().is_some());
    clock.advance(Duration::seconds(1));
    assert!(store.get(&id).await.unwrap().is_none());
}

async fn revoke_all(store: &dyn SessionStore, _clock: &ManualClock) {
    let t = TenantId::new();
    let (ada, bob) = (PersonId::new(), PersonId::new());
    let a1 = store.create(t, ada).await.unwrap();
    let a2 = store.create(t, ada).await.unwrap();
    let b1 = store.create(t, bob).await.unwrap();
    assert_eq!(store.revoke_all_for(ada).await.unwrap(), 2);
    assert!(store.get(&a1).await.unwrap().is_none());
    assert!(store.get(&a2).await.unwrap().is_none());
    assert!(store.get(&b1).await.unwrap().is_some());
    assert_eq!(store.revoke_all_for(ada).await.unwrap(), 0);
}

macro_rules! both {
    ($name:ident, $scenario:ident) => {
        #[tokio::test]
        async fn $name() {
            let c = clock();
            $scenario(
                &MemorySessions::new(Arc::new(c.clone()), SessionConfig::default()),
                &c,
            )
            .await;
            let Some(db) = TestDb::migrated(stringify!($name)).await else {
                return;
            };
            let c = clock();
            let pg = PgSessions::with_clock(
                db.pool.clone(),
                Arc::new(c.clone()),
                SessionConfig::default(),
            );
            $scenario(&pg, &c).await;
            db.cleanup().await;
        }
    };
}

both!(create_get_revoke_same_as_memory, create_get_revoke);
both!(idle_and_absolute_limits_same_as_memory, idle_and_absolute);
both!(revoke_all_same_as_memory, revoke_all);

#[tokio::test]
async fn only_a_hash_is_stored_and_sessions_survive_reconnect() {
    let Some(db) = TestDb::migrated("only_a_hash_is_stored_and_sessions_survive_reconnect").await
    else {
        return;
    };
    let c = clock();
    let sessions = PgSessions::with_clock(
        db.pool.clone(),
        Arc::new(c.clone()),
        SessionConfig::default(),
    );
    let (t, p) = (TenantId::new(), PersonId::new());
    let id = sessions.create(t, p).await.unwrap();

    let rows = sqlx::query("SELECT digest FROM sessions")
        .fetch_all(&db.pool)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    let digest: Vec<u8> = rows[0].get("digest");
    assert_eq!(digest, id.digest().to_vec());
    assert!(
        !digest
            .windows(8)
            .any(|w| id.as_str().as_bytes().windows(8).any(|v| v == w))
    );

    let fresh = PgSessions::with_clock(
        db.reconnect().await,
        Arc::new(c.clone()),
        SessionConfig::default(),
    );
    let s = fresh.get(&id).await.unwrap().unwrap();
    assert_eq!((s.tenant, s.person), (t, p));
    db.cleanup().await;
}

#[tokio::test]
async fn ended_sessions_are_removed() {
    let Some(db) = TestDb::migrated("ended_sessions_are_removed").await else {
        return;
    };
    let c = clock();
    let sessions = PgSessions::with_clock(
        db.pool.clone(),
        Arc::new(c.clone()),
        SessionConfig::default(),
    );
    let id = sessions
        .create(TenantId::new(), PersonId::new())
        .await
        .unwrap();
    c.advance(Duration::hours(13));
    assert!(sessions.get(&id).await.unwrap().is_none());
    let n: i64 = sqlx::query("SELECT count(*) AS n FROM sessions")
        .fetch_one(&db.pool)
        .await
        .unwrap()
        .get("n");
    assert_eq!(n, 0);
    // Creating a session sweeps other ended ones.
    let stale = sessions
        .create(TenantId::new(), PersonId::new())
        .await
        .unwrap();
    c.advance(Duration::hours(13));
    sessions
        .create(TenantId::new(), PersonId::new())
        .await
        .unwrap();
    let n: i64 = sqlx::query("SELECT count(*) AS n FROM sessions")
        .fetch_one(&db.pool)
        .await
        .unwrap()
        .get("n");
    assert_eq!(n, 1);
    assert!(sessions.get(&stale).await.unwrap().is_none());
    db.cleanup().await;
}
