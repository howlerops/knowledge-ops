//! A read scope for one worker job (spec 0155): a question put to the store twice in one job is
//! asked once.
//!
//! [`scope`] runs a future with a fresh, empty memory in a `tokio` task-local. A backend (see
//! `ko-store-pg`) that finds a scope active answers a repeated read from it: [`memo`] for one
//! read, [`recall`] and [`remember`] where a read is answered in parts, [`head_memo`] for the
//! branch head, which is forgotten when a commit attempt made in the scope on that branch
//! returns ([`head_guard`]). Nothing here knows what a "read" is: the key is a string the
//! backend builds (tenant, commit and the statement's arguments), the value is whatever the
//! backend returned.
//!
//! **Not shared.** The memory belongs to the scope: a task-local does not follow
//! `tokio::spawn`, so a spawned task reads without it; two scopes (two jobs, two lanes, two
//! tenants) never see each other's entries; a read outside any scope does not touch it. Entries
//! are kept per tenant. Errors are never remembered (the caller only stores an `Ok`).
//!
//! **Purge.** [`note_purge`] is called by a backend that rewrote a tenant's history in this
//! process. Every scope drops what it holds for that tenant at its next access, and a read that
//! was in flight across the purge is not stored. Other tenants' entries stay. What another process purges is not seen here: see `AGENTS.md`.
//!
//! **Bounded.** A scope keeps at most [`Limits::max_entries`] entries and [`Limits::max_bytes`]
//! (an estimate the backend gives with each value). Past either, it stops remembering: nothing
//! is evicted, and every read still returns its answer. The memory is freed when the scope's
//! future ends or is dropped, whatever the exit.

use std::any::Any;
use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use ko_kernel::TenantId;

/// Entries one scope keeps by default.
pub const MAX_ENTRIES: usize = 20_000;
/// Estimated bytes one scope keeps by default (64 MiB).
pub const MAX_BYTES: usize = 64 * 1024 * 1024;

/// The cap of a scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_entries: usize,
    pub max_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_entries: MAX_ENTRIES,
            max_bytes: MAX_BYTES,
        }
    }
}

/// What a scope holds now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Stats {
    pub entries: usize,
    pub bytes: usize,
}

/// Purges seen in this process, in all: zero until the first (a read then takes no lock).
static PURGE_COUNT: AtomicU64 = AtomicU64::new(0);

/// How many purges of a tenant this process has seen. A scope that last looked at an older
/// value for a tenant drops what it holds for it.
static PURGED: RwLock<Option<HashMap<TenantId, u64>>> = RwLock::new(None);

fn tenant_epoch(tenant: TenantId) -> u64 {
    if PURGE_COUNT.load(Ordering::SeqCst) == 0 {
        return 0;
    }
    PURGED
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(&tenant))
        .copied()
        .unwrap_or(0)
}

struct Slot {
    value: Box<dyn Any + Send + Sync>,
    bytes: usize,
}

#[derive(Default)]
struct Mem {
    epoch: u64,
    reads: HashMap<String, Slot>,
    heads: HashMap<String, Slot>,
    /// Bumped each time the head of the branch is forgotten; kept across a purge.
    head_gen: HashMap<String, u64>,
}

struct State {
    limits: Limits,
    entries: usize,
    bytes: usize,
    tenants: HashMap<TenantId, Mem>,
}

impl State {
    /// The tenant's memory, emptied first when a purge of the tenant happened since it was last
    /// looked at.
    fn mem(&mut self, tenant: TenantId) -> &mut Mem {
        let now = tenant_epoch(tenant);
        let mem = self.tenants.entry(tenant).or_default();
        if mem.epoch != now {
            mem.epoch = now;
            let slots = mem.reads.values().chain(mem.heads.values());
            let (n, b) = slots.fold((0usize, 0usize), |(n, b), s| (n + 1, b + s.bytes));
            mem.reads.clear();
            mem.heads.clear();
            self.entries = self.entries.saturating_sub(n);
            self.bytes = self.bytes.saturating_sub(b);
        }
        mem
    }

    fn sync_all(&mut self) {
        let tenants: Vec<TenantId> = self.tenants.keys().copied().collect();
        for t in tenants {
            self.mem(t);
        }
    }

    fn room(&self, bytes: usize) -> bool {
        self.entries < self.limits.max_entries
            && self.bytes.saturating_add(bytes) <= self.limits.max_bytes
    }
}

struct Scope(Mutex<State>);

impl Scope {
    fn new(limits: Limits) -> Self {
        Scope(Mutex::new(State {
            limits,
            entries: 0,
            bytes: 0,
            tenants: HashMap::new(),
        }))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

tokio::task_local! {
    static SCOPE: Arc<Scope>;
    /// Set by [`outside_scope`]: the scope of the task is not to be used for the future inside.
    static BYPASS: bool;
}

fn with_scope<R>(f: impl FnOnce(&Scope) -> R) -> Option<R> {
    if BYPASS.try_with(|b| *b).unwrap_or(false) {
        return None;
    }
    SCOPE.try_with(|s| f(s)).ok()
}

/// Runs `future` as if the calling task had no scope: every read inside goes to the backend
/// (the real branch head, no remembered answers) and nothing is remembered or forgotten. For
/// work that is not the job's own and must see what is committed now, such as the text
/// index's catch-up (spec 0167). A [`scope`] started inside it is a scope again.
pub fn outside_scope<F: Future>(future: F) -> impl Future<Output = F::Output> {
    BYPASS.scope(true, future)
}

/// Runs `future` with a fresh read scope (the default [`Limits`]). A scope started inside
/// another replaces it for its own future.
pub fn scope<F: Future>(future: F) -> impl Future<Output = F::Output> {
    scope_with(Limits::default(), future)
}

/// [`scope`] with a cap of the caller's choosing.
pub fn scope_with<F: Future>(limits: Limits, future: F) -> impl Future<Output = F::Output> {
    BYPASS.scope(false, SCOPE.scope(Arc::new(Scope::new(limits)), future))
}

/// Whether the calling task runs inside a scope.
pub fn is_active() -> bool {
    with_scope(|_| ()).is_some()
}

/// What the calling task's scope holds (`None` outside a scope).
pub fn stats() -> Option<Stats> {
    with_scope(|s| {
        let mut st = s.lock();
        st.sync_all();
        Stats {
            entries: st.entries,
            bytes: st.bytes,
        }
    })
}

/// Taken before a read starts; a value read under it is stored only if no purge of its tenant
/// happened since.
#[derive(Debug, Clone, Copy)]
pub struct Ticket {
    epoch: u64,
}

/// The ticket for a read of `tenant` about to start, or `None` outside a scope (the read is not
/// memoized).
pub fn ticket(tenant: TenantId) -> Option<Ticket> {
    with_scope(|_| Ticket {
        epoch: tenant_epoch(tenant),
    })
}

/// The value remembered for `key` of `tenant` in this scope, if it is a `T`.
pub fn recall<T: Any + Clone>(tenant: TenantId, key: &str) -> Option<T> {
    with_scope(|s| {
        let mut st = s.lock();
        st.mem(tenant)
            .reads
            .get(key)?
            .value
            .downcast_ref::<T>()
            .cloned()
    })?
}

/// Remembers `value` (of about `bytes`) for `key` of `tenant`, unless the scope is full, a
/// purge happened since `ticket`, or there is no scope.
pub fn remember<T: Any + Clone + Send + Sync>(
    ticket: Ticket,
    tenant: TenantId,
    key: String,
    value: &T,
    bytes: usize,
) {
    with_scope(|s| {
        let mut st = s.lock();
        let mem_room = st.room(bytes);
        let mem = st.mem(tenant);
        if ticket.epoch != mem.epoch || !mem_room {
            return;
        }
        let slot = Slot {
            value: Box::new(value.clone()),
            bytes,
        };
        let old = mem.reads.insert(key, slot);
        if let Some(old) = old {
            st.bytes = st.bytes.saturating_sub(old.bytes);
        } else {
            st.entries += 1;
        }
        st.bytes = st.bytes.saturating_add(bytes);
    });
}

/// Answers `read` from the scope when `key` was answered before in it, else runs `read` and
/// remembers an `Ok` answer (`bytes` estimates its size). Outside a scope it only runs `read`.
pub async fn memo<T, E, Fut>(
    tenant: TenantId,
    key: String,
    bytes: impl FnOnce(&T) -> usize,
    read: impl FnOnce() -> Fut,
) -> Result<T, E>
where
    T: Any + Clone + Send + Sync,
    Fut: Future<Output = Result<T, E>>,
{
    let Some(ticket) = ticket(tenant) else {
        return read().await;
    };
    if let Some(v) = recall::<T>(tenant, &key) {
        return Ok(v);
    }
    let v = read().await?;
    let n = bytes(&v);
    remember(ticket, tenant, key, &v, n);
    Ok(v)
}

/// The branch head of `tenant`: the one this scope read before, else what `read` returns (an
/// `Ok` answer is remembered) until [`head_guard`] forgets it.
pub async fn head_memo<T, E, Fut>(
    tenant: TenantId,
    branch: &str,
    read: impl FnOnce() -> Fut,
) -> Result<T, E>
where
    T: Any + Clone + Send + Sync,
    Fut: Future<Output = Result<T, E>>,
{
    // What the head read must still match when it ends: the tenant's purge count and the
    // branch's forget count, both as they were when it began.
    let Some((epoch, gen_at_start, hit)) = with_scope(|s| {
        let mut st = s.lock();
        let mem = st.mem(tenant);
        let hit = mem
            .heads
            .get(branch)
            .and_then(|h| h.value.downcast_ref::<T>())
            .cloned();
        (
            mem.epoch,
            mem.head_gen.get(branch).copied().unwrap_or(0),
            hit,
        )
    }) else {
        return read().await;
    };
    if let Some(h) = hit {
        return Ok(h);
    }
    let head = read().await?;
    with_scope(|s| {
        let mut st = s.lock();
        let room = st.room(HEAD_BYTES);
        let mem = st.mem(tenant);
        let gen_now = mem.head_gen.get(branch).copied().unwrap_or(0);
        // A purge or a commit attempt since the read began: what it saw may be out of date.
        if epoch != mem.epoch || gen_now != gen_at_start || mem.heads.contains_key(branch) {
            return;
        }
        if !room {
            return;
        }
        mem.heads.insert(
            branch.to_owned(),
            Slot {
                value: Box::new(head.clone()),
                bytes: HEAD_BYTES,
            },
        );
        st.entries += 1;
        st.bytes = st.bytes.saturating_add(HEAD_BYTES);
    });
    Ok(head)
}

/// What a remembered head is counted as.
const HEAD_BYTES: usize = 512;

/// Forgets the head this scope remembers for the branch, and refuses any head read that began
/// before now. No effect outside a scope.
pub fn forget_head(tenant: TenantId, branch: &str) {
    with_scope(|s| {
        let mut st = s.lock();
        let mem = st.mem(tenant);
        *mem.head_gen.entry(branch.to_owned()).or_insert(0) += 1;
        let freed = mem.heads.remove(branch).map_or(0, |h| h.bytes);
        if freed > 0 {
            st.entries = st.entries.saturating_sub(1);
            st.bytes = st.bytes.saturating_sub(freed);
        }
    });
}

/// Forgets the branch head when dropped: made at the start of a commit attempt (or anything
/// else that moves a branch), it fires when the attempt returns, whether it succeeded, failed
/// with `HeadMoved`, or was cancelled.
#[must_use = "the head is forgotten when this is dropped"]
pub struct HeadGuard {
    tenant: TenantId,
    branch: String,
}

pub fn head_guard(tenant: TenantId, branch: &str) -> HeadGuard {
    HeadGuard {
        tenant,
        branch: branch.to_owned(),
    }
}

impl Drop for HeadGuard {
    fn drop(&mut self) {
        forget_head(self.tenant, &self.branch);
    }
}

/// Tells every scope in this process that history of `tenant` was rewritten: they drop what
/// they hold for it. Made by a backend after its purge, whether the purge succeeded or not (use
/// [`PurgeMark`]).
pub fn note_purge(tenant: TenantId) {
    let mut map = PURGED.write().unwrap_or_else(|e| e.into_inner());
    *map.get_or_insert_with(HashMap::new)
        .entry(tenant)
        .or_insert(0) += 1;
    PURGE_COUNT.fetch_add(1, Ordering::SeqCst);
}

/// Calls [`note_purge`] when dropped.
#[must_use = "the purge is noted when this is dropped"]
pub struct PurgeMark(pub TenantId);

impl Drop for PurgeMark {
    fn drop(&mut self) {
        note_purge(self.0);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    async fn read(calls: &AtomicUsize, v: u32) -> Result<u32, String> {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(v)
    }

    #[tokio::test]
    async fn outside_a_scope_nothing_is_remembered() {
        let t = TenantId::new();
        let calls = AtomicUsize::new(0);
        for _ in 0..3 {
            let v = memo(t, "k".into(), |_| 8, || read(&calls, 1)).await;
            assert_eq!(v, Ok(1));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert!(!is_active());
        assert_eq!(stats(), None);
        assert!(ticket(t).is_none());
    }

    #[tokio::test]
    async fn inside_a_scope_a_key_is_read_once_per_tenant_and_errors_are_not_kept() {
        let (a, b) = (TenantId::new(), TenantId::new());
        let calls = AtomicUsize::new(0);
        scope(async {
            for _ in 0..3 {
                assert_eq!(memo(a, "k".into(), |_| 8, || read(&calls, 1)).await, Ok(1));
            }
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            assert_eq!(memo(b, "k".into(), |_| 8, || read(&calls, 2)).await, Ok(2));
            assert_eq!(calls.load(Ordering::SeqCst), 2);
            for _ in 0..2 {
                let r: Result<u32, String> =
                    memo(a, "bad".into(), |_| 8, || async { Err("no".to_owned()) }).await;
                assert!(r.is_err());
            }
            assert_eq!(stats().map(|s| s.entries), Some(2));
            // A nested scope is a fresh one.
            scope(async {
                assert_eq!(stats(), Some(Stats::default()));
            })
            .await;
        })
        .await;
    }

    #[tokio::test]
    async fn the_cap_stops_remembering_and_never_evicts() {
        let t = TenantId::new();
        let calls = AtomicUsize::new(0);
        let limits = Limits {
            max_entries: 2,
            max_bytes: 100,
        };
        scope_with(limits, async {
            for k in 0..5u32 {
                let key = format!("k{k}");
                assert_eq!(memo(t, key, |_| 10, || read(&calls, k)).await, Ok(k));
            }
            assert_eq!(stats().map(|s| s.entries), Some(2));
            let before = calls.load(Ordering::SeqCst);
            // The first two are still there; the rest are read again.
            for k in 0..5u32 {
                let key = format!("k{k}");
                assert_eq!(memo(t, key, |_| 10, || read(&calls, k)).await, Ok(k));
            }
            assert_eq!(calls.load(Ordering::SeqCst) - before, 3);
        })
        .await;
        scope_with(
            Limits {
                max_entries: 10,
                max_bytes: 25,
            },
            async {
                for k in 0..5u32 {
                    let _ = memo(t, format!("b{k}"), |_| 10, || read(&calls, k)).await;
                }
                assert_eq!(
                    stats(),
                    Some(Stats {
                        entries: 2,
                        bytes: 20
                    })
                );
            },
        )
        .await;
    }

    #[tokio::test]
    async fn a_head_is_kept_until_the_guard_drops_and_a_read_across_it_is_not_kept() {
        let t = TenantId::new();
        let calls = AtomicUsize::new(0);
        scope(async {
            for _ in 0..3 {
                assert_eq!(head_memo(t, "main", || read(&calls, 1)).await, Ok(1));
            }
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            // Another branch is its own.
            assert_eq!(head_memo(t, "side", || read(&calls, 5)).await, Ok(5));
            drop(head_guard(t, "main"));
            assert_eq!(head_memo(t, "main", || read(&calls, 2)).await, Ok(2));
            assert_eq!(head_memo(t, "side", || read(&calls, 6)).await, Ok(5));
            // A read that began before a commit attempt returned is not stored.
            forget_head(t, "main");
            let r = head_memo(t, "main", || async {
                forget_head(t, "main");
                Ok::<_, String>(9)
            })
            .await;
            assert_eq!(r, Ok(9));
            assert_eq!(head_memo(t, "main", || read(&calls, 3)).await, Ok(3));
        })
        .await;
        // No scope: the guard is a no-op.
        drop(head_guard(t, "main"));
    }

    #[tokio::test]
    async fn a_purge_drops_every_scope_and_a_read_across_it_is_not_kept() {
        let t = TenantId::new();
        let calls = AtomicUsize::new(0);
        scope(async {
            memo(t, "k".into(), |_| 8, || read(&calls, 1))
                .await
                .unwrap();
            head_memo(t, "main", || read(&calls, 1)).await.unwrap();
            assert_eq!(stats().map(|s| s.entries), Some(2));
            {
                let _mark = PurgeMark(t);
            }
            assert_eq!(stats(), Some(Stats::default()));
            memo(t, "k".into(), |_| 8, || read(&calls, 1))
                .await
                .unwrap();
            assert_eq!(calls.load(Ordering::SeqCst), 3);
            // The purge lands while a read is in flight: its answer is returned, not kept.
            let v = memo(
                t,
                "slow".into(),
                |_| 8,
                || async {
                    note_purge(t);
                    Ok::<_, String>(4)
                },
            )
            .await;
            assert_eq!(v, Ok(4));
            assert_eq!(stats().map(|s| s.entries), Some(0));
        })
        .await;
    }

    #[tokio::test]
    async fn outside_scope_reads_through_and_touches_nothing() {
        let t = TenantId::new();
        let calls = AtomicUsize::new(0);
        scope(async {
            assert_eq!(head_memo(t, "main", || read(&calls, 1)).await, Ok(1));
            outside_scope(async {
                assert!(!is_active());
                // The scope's head is not used, and what is read here is not kept.
                assert_eq!(head_memo(t, "main", || read(&calls, 2)).await, Ok(2));
                assert_eq!(head_memo(t, "main", || read(&calls, 3)).await, Ok(3));
                assert_eq!(memo(t, "k".into(), |_| 8, || read(&calls, 4)).await, Ok(4));
                assert_eq!(memo(t, "k".into(), |_| 8, || read(&calls, 5)).await, Ok(5));
                // A scope inside it is a scope again.
                scope(async {
                    assert!(is_active());
                })
                .await;
            })
            .await;
            assert!(is_active());
            // The scope still holds its own head and nothing else.
            assert_eq!(head_memo(t, "main", || read(&calls, 9)).await, Ok(1));
            assert_eq!(stats().map(|s| s.entries), Some(1));
        })
        .await;
    }

    #[tokio::test]
    async fn a_spawned_task_has_no_scope() {
        scope(async {
            assert!(is_active());
            let spawned = tokio::spawn(async { is_active() }).await;
            assert_eq!(spawned.ok(), Some(false));
        })
        .await;
    }
}
