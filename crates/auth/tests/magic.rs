#![allow(clippy::unwrap_used, clippy::expect_used)]

//! One-time sign-in links (spec 0208): the in-memory store, and Postgres when
//! `KO_TEST_DATABASE_URL` is set. Time is a `ManualClock`; nothing sleeps.

mod pg;

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use ko_auth::{
    ADMIN_LINK_TTL, EMAIL_LINK_TTL, MAX_LIVE_TOKENS, MagicToken, MagicTokens, ManualClock,
    MemoryMagicTokens, MemorySessions, PgMagicTokens, SessionConfig, SessionStore,
};
use ko_kernel::{PersonId, TenantId};

fn t0() -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000, 0).unwrap()
}

#[test]
fn a_token_has_a_fixed_shape_and_never_prints() {
    let t = MagicToken::generate().unwrap();
    assert_eq!(t.expose().len(), 43);
    assert!(MagicToken::parse(t.expose()).is_some());
    assert!(!format!("{t:?}").contains(t.expose()));
    for bad in [
        "",
        "short",
        &"a".repeat(42),
        &"a".repeat(44),
        &format!("{}!", "a".repeat(42)),
    ] {
        assert!(MagicToken::parse(bad).is_none(), "{bad}");
    }
    assert_ne!(t, MagicToken::generate().unwrap());
}

async fn spend_once(store: &dyn MagicTokens) {
    let (tenant, person) = (TenantId::new(), PersonId::new());
    let token = store
        .issue(tenant, person, t0(), EMAIL_LINK_TTL, MAX_LIVE_TOKENS)
        .await
        .unwrap()
        .unwrap();
    let grant = store.redeem(&token, t0()).await.unwrap().unwrap();
    assert_eq!((grant.tenant, grant.person), (tenant, person));
    // The second use finds nothing.
    assert!(store.redeem(&token, t0()).await.unwrap().is_none());
    // A token never issued finds nothing.
    let other = MagicToken::generate().unwrap();
    assert!(store.redeem(&other, t0()).await.unwrap().is_none());
}

async fn expiry_is_by_the_given_time(store: &dyn MagicTokens) {
    let (tenant, person) = (TenantId::new(), PersonId::new());
    let just_in_time = store
        .issue(tenant, person, t0(), EMAIL_LINK_TTL, 5)
        .await
        .unwrap()
        .unwrap();
    assert!(
        store
            .redeem(&just_in_time, t0() + EMAIL_LINK_TTL - Duration::seconds(1))
            .await
            .unwrap()
            .is_some()
    );
    let late = store
        .issue(tenant, person, t0(), EMAIL_LINK_TTL, 5)
        .await
        .unwrap()
        .unwrap();
    assert!(
        store
            .redeem(&late, t0() + EMAIL_LINK_TTL)
            .await
            .unwrap()
            .is_none()
    );
    // And a token that expired is gone, not merely refused: it cannot come back with the clock.
    assert!(store.redeem(&late, t0()).await.unwrap().is_none());
    // An admin's link is longer.
    assert_eq!(ADMIN_LINK_TTL, Duration::minutes(30));
    let admin = store
        .issue(tenant, person, t0(), ADMIN_LINK_TTL, 5)
        .await
        .unwrap()
        .unwrap();
    assert!(
        store
            .redeem(&admin, t0() + Duration::minutes(29))
            .await
            .unwrap()
            .is_some()
    );
}

async fn at_most_five_live(store: &dyn MagicTokens) {
    let (tenant, person) = (TenantId::new(), PersonId::new());
    let mut issued = Vec::new();
    for _ in 0..MAX_LIVE_TOKENS {
        issued.push(
            store
                .issue(tenant, person, t0(), EMAIL_LINK_TTL, MAX_LIVE_TOKENS)
                .await
                .unwrap()
                .unwrap(),
        );
    }
    assert!(
        store
            .issue(tenant, person, t0(), EMAIL_LINK_TTL, MAX_LIVE_TOKENS)
            .await
            .unwrap()
            .is_none()
    );
    // Someone else is not held back by it.
    assert!(
        store
            .issue(
                tenant,
                PersonId::new(),
                t0(),
                EMAIL_LINK_TTL,
                MAX_LIVE_TOKENS
            )
            .await
            .unwrap()
            .is_some()
    );
    // Spending one frees a place; expiry frees them all.
    store.redeem(&issued[0], t0()).await.unwrap().unwrap();
    assert!(
        store
            .issue(tenant, person, t0(), EMAIL_LINK_TTL, MAX_LIVE_TOKENS)
            .await
            .unwrap()
            .is_some()
    );
    let later = t0() + EMAIL_LINK_TTL + Duration::seconds(1);
    assert!(
        store
            .issue(tenant, person, later, EMAIL_LINK_TTL, MAX_LIVE_TOKENS)
            .await
            .unwrap()
            .is_some()
    );
}

async fn revoke_person(store: &dyn MagicTokens) {
    let (tenant, ada, bob) = (TenantId::new(), PersonId::new(), PersonId::new());
    let a1 = store
        .issue(tenant, ada, t0(), EMAIL_LINK_TTL, 5)
        .await
        .unwrap()
        .unwrap();
    let a2 = store
        .issue(tenant, ada, t0(), EMAIL_LINK_TTL, 5)
        .await
        .unwrap()
        .unwrap();
    let b1 = store
        .issue(tenant, bob, t0(), EMAIL_LINK_TTL, 5)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(store.revoke_person(ada).await.unwrap(), 2);
    assert!(store.redeem(&a1, t0()).await.unwrap().is_none());
    assert!(store.redeem(&a2, t0()).await.unwrap().is_none());
    assert!(store.redeem(&b1, t0()).await.unwrap().is_some());
    assert_eq!(store.revoke_person(ada).await.unwrap(), 0);
}

/// Many tasks redeem one token at once: exactly one wins.
async fn one_winner_among_many(store: Arc<dyn MagicTokens>) {
    let token = store
        .issue(TenantId::new(), PersonId::new(), t0(), EMAIL_LINK_TTL, 5)
        .await
        .unwrap()
        .unwrap();
    let mut tasks = Vec::new();
    for _ in 0..16 {
        let (store, token) = (store.clone(), token.clone());
        tasks.push(tokio::spawn(async move {
            store.redeem(&token, t0()).await.unwrap().is_some()
        }));
    }
    let mut winners = 0;
    for t in tasks {
        winners += usize::from(t.await.unwrap());
    }
    assert_eq!(winners, 1);
}

#[tokio::test]
async fn memory_a_token_works_once() {
    spend_once(&MemoryMagicTokens::new()).await;
}

#[tokio::test]
async fn memory_expiry_follows_the_given_time() {
    expiry_is_by_the_given_time(&MemoryMagicTokens::new()).await;
}

#[tokio::test]
async fn memory_five_live_tokens_at_most() {
    at_most_five_live(&MemoryMagicTokens::new()).await;
}

#[tokio::test]
async fn memory_revoking_a_person_deletes_their_tokens() {
    revoke_person(&MemoryMagicTokens::new()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn memory_concurrent_redeems_have_one_winner() {
    one_winner_among_many(Arc::new(MemoryMagicTokens::new())).await;
}

#[tokio::test]
async fn memory_the_store_keeps_hashes_not_tokens() {
    let store = MemoryMagicTokens::new();
    let token = store
        .issue(TenantId::new(), PersonId::new(), t0(), EMAIL_LINK_TTL, 5)
        .await
        .unwrap()
        .unwrap();
    let keys = store.stored_keys();
    assert_eq!(keys.len(), 1);
    assert!(!keys[0].contains(token.expose()));
    assert_eq!(keys[0].len(), 64);
}

/// The session store carries its tokens: memory sessions answer with a working store.
#[tokio::test]
async fn memory_sessions_carry_a_token_store() {
    let clock = ManualClock::new(t0());
    let sessions = MemorySessions::new(Arc::new(clock), SessionConfig::default());
    let store = sessions.magic_tokens().unwrap();
    let t = store
        .issue(TenantId::new(), PersonId::new(), t0(), EMAIL_LINK_TTL, 5)
        .await
        .unwrap()
        .unwrap();
    // The same store each time, so two handles see one table.
    assert!(
        sessions
            .magic_tokens()
            .unwrap()
            .redeem(&t, t0())
            .await
            .unwrap()
            .is_some()
    );
}

// ---------------------------------------------------------------- Postgres

macro_rules! pg_test {
    ($name:ident, |$store:ident| $body:expr) => {
        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn $name() {
            let Some(db) = pg::test_db(stringify!($name)).await else {
                return;
            };
            let $store = PgMagicTokens::new(db.pool.clone());
            $store.ensure_schema().await.unwrap();
            $body.await;
            db.cleanup().await;
        }
    };
}

pg_test!(pg_a_token_works_once, |s| spend_once(&s));
pg_test!(pg_expiry_follows_the_given_time, |s| {
    expiry_is_by_the_given_time(&s)
});
pg_test!(pg_five_live_tokens_at_most, |s| at_most_five_live(&s));
pg_test!(
    pg_revoking_a_person_deletes_their_tokens,
    |s| revoke_person(&s)
);
pg_test!(pg_concurrent_redeems_have_one_winner, |s| {
    one_winner_among_many(Arc::new(s))
});

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pg_ensure_schema_is_idempotent_and_safe_from_two_processes_at_once() {
    let Some(db) = pg::test_db("pg_ensure_schema").await else {
        return;
    };
    let a = PgMagicTokens::new(db.pool.clone());
    let b = PgMagicTokens::new(db.reconnect().await);
    let (ra, rb) = tokio::join!(a.ensure_schema(), b.ensure_schema());
    ra.unwrap();
    rb.unwrap();
    a.ensure_schema().await.unwrap();
    db.cleanup().await;
}

/// Two processes: two pools (two stores) on one database. A token issued by one is redeemed by
/// the other, once; and a restart (a new pool) loses nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pg_two_processes_and_a_restart_share_tokens() {
    let Some(db) = pg::test_db("pg_two_processes").await else {
        return;
    };
    let first = PgMagicTokens::new(db.pool.clone());
    first.ensure_schema().await.unwrap();
    let second = PgMagicTokens::new(db.reconnect().await);
    let (tenant, person) = (TenantId::new(), PersonId::new());
    let token = first
        .issue(tenant, person, t0(), EMAIL_LINK_TTL, 5)
        .await
        .unwrap()
        .unwrap();
    // A "restart" of the first process: its pool is replaced by a new one.
    let restarted = PgMagicTokens::new(db.reconnect().await);
    let (a, b) = tokio::join!(second.redeem(&token, t0()), restarted.redeem(&token, t0()));
    let wins = usize::from(a.unwrap().is_some()) + usize::from(b.unwrap().is_some());
    assert_eq!(wins, 1, "one process spends it, the other finds it gone");
    // The cap is shared too.
    for _ in 0..MAX_LIVE_TOKENS {
        first
            .issue(tenant, person, t0(), EMAIL_LINK_TTL, 5)
            .await
            .unwrap()
            .unwrap();
    }
    assert!(
        second
            .issue(tenant, person, t0(), EMAIL_LINK_TTL, 5)
            .await
            .unwrap()
            .is_none()
    );
    db.cleanup().await;
}

/// A dump of the table cannot be turned into a link: only the SHA-256 is stored.
#[tokio::test]
async fn pg_the_table_holds_hashes_not_tokens() {
    use sqlx::Row;
    let Some(db) = pg::test_db("pg_hashes").await else {
        return;
    };
    let store = PgMagicTokens::new(db.pool.clone());
    store.ensure_schema().await.unwrap();
    let token = store
        .issue(TenantId::new(), PersonId::new(), t0(), EMAIL_LINK_TTL, 5)
        .await
        .unwrap()
        .unwrap();
    let rows = sqlx::query("SELECT digest FROM magic_tokens")
        .fetch_all(&db.pool)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    let digest: Vec<u8> = rows[0].try_get("digest").unwrap();
    assert_eq!(digest, token.digest().to_vec());
    assert!(!String::from_utf8_lossy(&digest).contains(token.expose()));
    db.cleanup().await;
}
