//! Which statement a by-property read uses (spec 0160).
//!
//! A read of type `T` by key `K` has two statements that return the same rows. The narrow one
//! looks the value up in the index on `props` alone: the cost of a call is the versions that
//! carry the value, of any type, and it plans and runs fastest when few versions of other types
//! name the value (a claim's subject, a pack's target). The wide one looks it up in the typed
//! index: its cost is the versions of type `T` only, at 0.1 to 0.2 ms more a call (spec 0157's
//! `Memory` by `person`: 3,250 versions of other types, 22.9 ms narrow, 1.5 ms wide).
//!
//! The store starts every (tenant, type, key) on the narrow one, and the narrow statement says
//! how many candidates the index produced (a row each, `PgStore::nodes_by_prop_path`). When the
//! candidates are many and mostly not the rows the read returns, the (type, key) is marked wide
//! and the next calls use the wide statement. The mark expires, so one wide value of a key whose
//! values are mostly narrow does not keep the key on the dearer statement: the first call after
//! expiry is a trial on the narrow one. The choice is only a cost choice: both statements return
//! the same rows (conformance and `tests/by_prop_cost.rs` decide), so a wrong choice, or two
//! (type, key) that hash alike, costs time and nothing else.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use uuid::Uuid;

/// How long a (type, key) stays on the wide statement before the next call tries the narrow one.
pub(crate) const WIDE_FOR: Duration = Duration::from_secs(300);

/// Fewer candidates than this are never wide: the narrow statement reads them in well under the
/// 0.1 to 0.2 ms the wide one adds.
const MIN_CANDIDATES: usize = 128;

/// Candidates per returned row from which a read is wide.
const RATIO: usize = 4;

/// Entries kept; past it the table is emptied (every key starts narrow again).
const CAP: usize = 4_096;

/// What a read of (tenant, type, path) uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Statement {
    Narrow,
    Wide,
}

/// A read with `candidates` candidates of which `matches` are rows of the type: wide?
pub(crate) fn is_wide(candidates: usize, matches: usize) -> bool {
    candidates >= MIN_CANDIDATES && candidates >= RATIO * matches.max(1)
}

pub(crate) struct Shapes {
    ttl: Duration,
    /// Hash of (tenant, type, path) to when the mark expires. A collision shares a mark: it can
    /// only change the statement a read uses.
    wide: Mutex<HashMap<u64, Instant>>,
}

impl Default for Shapes {
    fn default() -> Self {
        Self::new(WIDE_FOR)
    }
}

fn hash_of(tenant: Uuid, ty: &str, path: &[&str]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    tenant.hash(&mut h);
    ty.hash(&mut h);
    path.hash(&mut h);
    h.finish()
}

impl Shapes {
    pub(crate) fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            wide: Mutex::default(),
        }
    }

    pub(crate) fn pick(&self, tenant: Uuid, ty: &str, path: &[&str], now: Instant) -> Statement {
        let k = hash_of(tenant, ty, path);
        let m = self.wide.lock().unwrap_or_else(|e| e.into_inner());
        match m.get(&k) {
            Some(until) if *until > now => Statement::Wide,
            _ => Statement::Narrow,
        }
    }

    /// A call on the narrow statement saw `candidates` candidates and `matches` rows.
    pub(crate) fn saw(
        &self,
        tenant: Uuid,
        ty: &str,
        path: &[&str],
        candidates: usize,
        matches: usize,
        now: Instant,
    ) {
        let k = hash_of(tenant, ty, path);
        let mut m = self.wide.lock().unwrap_or_else(|e| e.into_inner());
        if is_wide(candidates, matches) {
            if m.len() >= CAP {
                m.clear();
            }
            m.insert(k, now + self.ttl);
        } else {
            m.remove(&k);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn few_candidates_or_mostly_matches_are_narrow() {
        assert!(!is_wide(79, 68), "a claim's subject");
        assert!(!is_wide(127, 0), "under the floor");
        assert!(!is_wide(600, 200), "history of the same type");
        assert!(is_wide(3_250, 30), "memories of a person");
        assert!(is_wide(128, 0));
        assert!(is_wide(128, 32));
        assert!(!is_wide(128, 33));
    }

    #[test]
    fn a_wide_mark_expires_and_a_narrow_call_clears_it() {
        let s = Shapes::default();
        let t = Uuid::from_u128(1);
        let t0 = Instant::now();
        assert_eq!(s.pick(t, "Memory", &["person"], t0), Statement::Narrow);
        s.saw(t, "Memory", &["person"], 3_250, 30, t0);
        assert_eq!(s.pick(t, "Memory", &["person"], t0), Statement::Wide);
        assert_eq!(
            s.pick(
                t,
                "Memory",
                &["person"],
                t0 + WIDE_FOR - Duration::from_millis(1)
            ),
            Statement::Wide
        );
        assert_eq!(
            s.pick(t, "Memory", &["person"], t0 + WIDE_FOR),
            Statement::Narrow,
            "expired: the next call is a trial"
        );
        // Other type, key and tenant are untouched.
        assert_eq!(s.pick(t, "Claim", &["person"], t0), Statement::Narrow);
        assert_eq!(s.pick(t, "Memory", &["who"], t0), Statement::Narrow);
        assert_eq!(
            s.pick(Uuid::from_u128(2), "Memory", &["person"], t0),
            Statement::Narrow
        );
        // A trial that finds the value narrow keeps it narrow.
        s.saw(t, "Memory", &["person"], 40, 30, t0 + WIDE_FOR);
        assert_eq!(
            s.pick(t, "Memory", &["person"], t0 + WIDE_FOR),
            Statement::Narrow
        );
    }

    #[test]
    fn the_table_is_bounded() {
        let s = Shapes::default();
        let t0 = Instant::now();
        for i in 0..(CAP + 10) {
            s.saw(Uuid::from_u128(1), &format!("T{i}"), &["k"], 1_000, 1, t0);
        }
        let n = s.wide.lock().map(|m| m.len()).unwrap_or(0);
        assert!(n <= CAP, "{n}");
    }
}
