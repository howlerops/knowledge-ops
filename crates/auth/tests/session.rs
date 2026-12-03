#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use chrono::{DateTime, Duration};
use ko_auth::{ManualClock, MemorySessions, SessionConfig, SessionId, SessionStore};
use ko_kernel::{PersonId, TenantId};

fn store() -> (ManualClock, MemorySessions) {
    let clock = ManualClock::new(DateTime::from_timestamp(1_800_000_000, 0).unwrap());
    let sessions = MemorySessions::new(Arc::new(clock.clone()), SessionConfig::default());
    (clock, sessions)
}

#[tokio::test]
async fn create_get_and_revoke() {
    let (_, sessions) = store();
    let (t, p) = (TenantId::new(), PersonId::new());
    let id = sessions.create(t, p).await.unwrap();
    let s = sessions.get(&id).await.unwrap().unwrap();
    assert_eq!((s.tenant, s.person), (t, p));
    assert_eq!(s.expires_at - s.created_at, Duration::days(7));

    assert!(sessions.revoke(&id).await.unwrap());
    assert!(sessions.get(&id).await.unwrap().is_none());
    assert!(!sessions.revoke(&id).await.unwrap());
}

#[tokio::test]
async fn ids_are_opaque_random_256_bit_values() {
    let (_, sessions) = store();
    let (t, p) = (TenantId::new(), PersonId::new());
    let a = sessions.create(t, p).await.unwrap();
    let b = sessions.create(t, p).await.unwrap();
    assert_ne!(a, b);
    // 32 bytes of URL-safe base64 without padding.
    assert_eq!(a.as_str().len(), 43);
    assert!(SessionId::parse(a.as_str()).is_some());
    // What does not have that shape never reaches the store.
    for junk in [
        "",
        "short",
        &"a".repeat(44),
        &format!("{}!", "a".repeat(42)),
    ] {
        assert!(SessionId::parse(junk).is_none(), "{junk}");
    }
    // Debug shows nothing.
    assert!(!format!("{a:?}").contains(a.as_str()));
}

#[tokio::test]
async fn the_store_holds_hashes_not_ids() {
    let (_, sessions) = store();
    let id = sessions
        .create(TenantId::new(), PersonId::new())
        .await
        .unwrap();
    let keys = sessions.stored_keys();
    assert_eq!(keys.len(), 1);
    assert!(!keys[0].contains(id.as_str()));
    assert_eq!(keys[0].len(), 64);
    let digest: String = id.digest().iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(keys[0], digest);
    // Replaying the stored hash as a cookie does not work.
    let replay = SessionId::parse(&keys[0][..43]);
    if let Some(replay) = replay {
        assert!(sessions.get(&replay).await.unwrap().is_none());
    }
}

#[tokio::test]
async fn idle_timeout_is_twelve_hours_from_the_last_request() {
    let (clock, sessions) = store();
    let id = sessions
        .create(TenantId::new(), PersonId::new())
        .await
        .unwrap();
    // Active every 11 hours: stays alive well past 12 hours in total.
    for _ in 0..3 {
        clock.advance(Duration::hours(11));
        assert!(sessions.get(&id).await.unwrap().is_some());
    }
    // Quiet for 12 hours: over.
    clock.advance(Duration::hours(12));
    assert!(sessions.get(&id).await.unwrap().is_none());
    assert!(sessions.is_empty());
}

#[tokio::test]
async fn just_inside_the_idle_window_is_alive() {
    let (clock, sessions) = store();
    let id = sessions
        .create(TenantId::new(), PersonId::new())
        .await
        .unwrap();
    clock.advance(Duration::hours(12) - Duration::seconds(1));
    assert!(sessions.get(&id).await.unwrap().is_some());
}

#[tokio::test]
async fn absolute_lifetime_is_seven_days_however_active() {
    let (clock, sessions) = store();
    let id = sessions
        .create(TenantId::new(), PersonId::new())
        .await
        .unwrap();
    // Touched every 6 hours for almost 7 days (27 * 6 h = 6 d 18 h).
    for _ in 0..27 {
        clock.advance(Duration::hours(6));
        assert!(sessions.get(&id).await.unwrap().is_some());
    }
    // One second before the 7 days it is alive; at 7 days it is gone although it was
    // used 5 hours 59 minutes earlier.
    clock.advance(Duration::hours(5) + Duration::minutes(59) + Duration::seconds(59));
    assert!(sessions.get(&id).await.unwrap().is_some());
    clock.advance(Duration::seconds(1));
    assert!(sessions.get(&id).await.unwrap().is_none());
}

#[tokio::test]
async fn revoke_all_for_a_person_leaves_others() {
    let (_, sessions) = store();
    let t = TenantId::new();
    let (ada, bob) = (PersonId::new(), PersonId::new());
    let a1 = sessions.create(t, ada).await.unwrap();
    let a2 = sessions.create(t, ada).await.unwrap();
    let b1 = sessions.create(t, bob).await.unwrap();
    assert_eq!(sessions.revoke_all_for(ada).await.unwrap(), 2);
    assert!(sessions.get(&a1).await.unwrap().is_none());
    assert!(sessions.get(&a2).await.unwrap().is_none());
    assert!(sessions.get(&b1).await.unwrap().is_some());
    assert_eq!(sessions.revoke_all_for(ada).await.unwrap(), 0);
}
