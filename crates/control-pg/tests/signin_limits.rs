#![allow(clippy::unwrap_used)]
//! Spec 0217: the daily sign-in counts and personal MCP tokens in Postgres.

mod common;
use common::TestDb;

use chrono::{DateTime, Duration, Utc};
use ko_auth::{PersonalTokens, SignInCounts, count_key};
use ko_control_pg::{PgPersonalTokens, PgSignInCounts};
use ko_kernel::{PersonId, TenantId};
use sqlx::Row;

fn t0() -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000, 0).unwrap()
}

#[tokio::test]
async fn counts_add_up_per_kind_key_and_day_across_pools() {
    let Some(db) = TestDb::migrated("counts_add_up_per_kind_key_and_day_across_pools").await else {
        return;
    };
    let day = t0().date_naive();
    let key = count_key("lea@example.com");
    let a = PgSignInCounts::new(db.pool.clone());
    // A second pool: another process, or the same one after an idle stop.
    let b = PgSignInCounts::new(db.reconnect().await);
    assert_eq!(a.bump("email", &key, day).await.unwrap(), 1);
    assert_eq!(b.bump("email", &key, day).await.unwrap(), 2);
    assert_eq!(a.bump("email", &key, day).await.unwrap(), 3);
    assert_eq!(a.bump("ip", &key, day).await.unwrap(), 1, "per kind");
    assert_eq!(
        a.bump("email", &count_key("ben@example.com"), day)
            .await
            .unwrap(),
        1,
        "per key"
    );
    let next = day.succ_opt().unwrap();
    assert_eq!(b.bump("email", &key, next).await.unwrap(), 1, "per day");
    // Only hashes are stored.
    let keys: Vec<String> = sqlx::query("SELECT key FROM signin_counts")
        .fetch_all(&db.pool)
        .await
        .unwrap()
        .iter()
        .map(|r| r.get::<String, _>("key"))
        .collect();
    assert!(keys.iter().all(|k| !k.contains('@') && k.len() == 64));
    // Old days are forgotten once a later day starts counting.
    let later = day + Duration::days(5);
    a.bump("email", &key, later).await.unwrap();
    let old: i64 = sqlx::query("SELECT count(*) AS n FROM signin_counts WHERE day < $1")
        .bind(later - Duration::days(2))
        .fetch_one(&db.pool)
        .await
        .unwrap()
        .get("n");
    assert_eq!(old, 0);
    db.cleanup().await;
}

#[tokio::test]
async fn personal_tokens_are_hashed_found_capped_expired_and_revoked() {
    let Some(db) =
        TestDb::migrated("personal_tokens_are_hashed_found_capped_expired_and_revoked").await
    else {
        return;
    };
    let s = PgPersonalTokens::new(db.pool.clone());
    let other = PgPersonalTokens::new(db.reconnect().await);
    let (t, p) = (TenantId::new(), PersonId::new());
    let (info, token) = s
        .create(t, p, "laptop", t0(), Duration::days(30), 2)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(info.name, "laptop");
    assert_eq!(info.expires_at, t0() + Duration::days(30));
    // Found from the other pool; the use is noted.
    let g = other
        .find(&token, t0() + Duration::hours(1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!((g.id, g.tenant, g.person), (info.id, t, p));
    let listed = s.list(t, p, t0()).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].last_used_at, Some(t0() + Duration::hours(1)));
    // The table holds the hash only.
    let digests: Vec<Vec<u8>> = sqlx::query("SELECT digest FROM personal_tokens")
        .fetch_all(&db.pool)
        .await
        .unwrap()
        .iter()
        .map(|r| r.get::<Vec<u8>, _>("digest"))
        .collect();
    assert_eq!(digests, vec![token.digest().to_vec()]);
    // The cap: two live; a third is refused.
    s.create(t, p, "phone", t0(), Duration::days(30), 2)
        .await
        .unwrap()
        .unwrap();
    assert!(
        s.create(t, p, "third", t0(), Duration::days(30), 2)
            .await
            .unwrap()
            .is_none()
    );
    // Ended tokens are not found and do not count.
    assert!(
        s.find(&token, t0() + Duration::days(31))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        s.create(
            t,
            p,
            "later",
            t0() + Duration::days(31),
            Duration::days(1),
            2
        )
        .await
        .unwrap()
        .is_some()
    );
    // Revoke: only the owner's own id.
    let mine = s.list(t, p, t0() + Duration::days(31)).await.unwrap();
    assert_eq!(mine.len(), 1);
    assert!(!s.revoke(t, PersonId::new(), mine[0].id).await.unwrap());
    assert!(s.revoke(t, p, mine[0].id).await.unwrap());
    assert!(!s.revoke(t, p, mine[0].id).await.unwrap());
    // Revoke everything of a person.
    let (_, again) = s
        .create(t, p, "again", t0(), Duration::days(30), 5)
        .await
        .unwrap()
        .unwrap();
    assert!(s.revoke_person(p).await.unwrap() >= 1);
    assert!(s.find(&again, t0()).await.unwrap().is_none());
    db.cleanup().await;
}
