//! The scope table of a commit, loaded once (spec 0107).
//!
//! Every read view and every write transaction needs the commit's scope table (scope id to
//! kind) to authorize nodes. Loading it is a typed read of every `Scope` node, and a commit is
//! immutable, so the table of a commit never changes: it is cached under
//! `(tenant, commit id)`.
//!
//! * **Key.** Always a resolved commit id, never a branch name, and always with the tenant, so a
//!   branch that moves reads a different key and two tenants can never see each other's entry
//!   (they could not even collide on ids: commit ids hash the tenant).
//! * **Bound.** At most `capacity` entries in all and `per_tenant` for one tenant; the least
//!   recently used entry goes first (a per-tenant overflow evicts that tenant's own entry, so a
//!   busy tenant cannot push every other tenant out). A table is an `Arc`, so a reader keeps its
//!   table after eviction.
//! * **Purge.** A purge rewrites stored history in place without changing commit ids, so the id
//!   alone cannot tell a stale table from a fresh one. `Graph::apply_purge` calls
//!   [`ScopeCache::forget_tenant`] before and after `Store::purge_history`; that drops the
//!   tenant's entries and bumps the tenant's epoch, and an insert made with an older epoch (a
//!   load that began before the purge) is refused. The next read loads from the rewritten
//!   store. Independently, a purge never names a `Scope` node (`DERIVED_TEXT` lists no scope
//!   type), so today the table is the same before and after; the invalidation keeps that from
//!   being something the cache relies on.
//! * **One cache per store.** The key does not name the store. `Graph` clones share one cache;
//!   share a cache between two `Graph`s only if they sit on the same store.
//! * Concurrent first reads of one commit may each load; the loads are identical and only the
//!   first insert is kept. There is no lock held across the store call.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use ko_kernel::{CommitId, ScopeId, ScopeKind, TenantId};

/// A commit's scope table.
pub type ScopeTable = Arc<BTreeMap<ScopeId, ScopeKind>>;

/// Default bound for the whole cache.
pub const DEFAULT_CAPACITY: usize = 1024;
/// Default bound for one tenant.
pub const DEFAULT_PER_TENANT: usize = 128;

struct Entry {
    used: u64,
    table: ScopeTable,
}

struct Inner {
    capacity: usize,
    per_tenant: usize,
    tick: u64,
    entries: HashMap<(TenantId, CommitId), Entry>,
    epochs: HashMap<TenantId, u64>,
}

impl Inner {
    fn epoch(&self, tenant: TenantId) -> u64 {
        self.epochs.get(&tenant).copied().unwrap_or(0)
    }

    fn evict_lru(&mut self, only: Option<TenantId>) {
        let victim = self
            .entries
            .iter()
            .filter(|((t, _), _)| only.is_none_or(|o| o == *t))
            .min_by_key(|(_, e)| e.used)
            .map(|(k, _)| k.clone());
        if let Some(k) = victim {
            self.entries.remove(&k);
        }
    }
}

/// Bounded cache of scope tables by tenant and commit. Cheap to clone; clones share entries.
#[derive(Clone)]
pub struct ScopeCache {
    inner: Arc<Mutex<Inner>>,
}

impl Default for ScopeCache {
    fn default() -> Self {
        Self::new(DEFAULT_CAPACITY, DEFAULT_PER_TENANT)
    }
}

impl ScopeCache {
    /// A cache of at most `capacity` entries, at most `per_tenant` of them for one tenant
    /// (both at least 1).
    pub fn new(capacity: usize, per_tenant: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            inner: Arc::new(Mutex::new(Inner {
                capacity,
                per_tenant: per_tenant.clamp(1, capacity),
                tick: 0,
                entries: HashMap::new(),
                epochs: HashMap::new(),
            })),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The cached table of `commit`, and the tenant's epoch to hand to [`ScopeCache::insert`]
    /// if the table has to be loaded.
    pub(crate) fn get(&self, tenant: TenantId, commit: &CommitId) -> (Option<ScopeTable>, u64) {
        let mut g = self.lock();
        g.tick += 1;
        let tick = g.tick;
        let epoch = g.epoch(tenant);
        let hit = g.entries.get_mut(&(tenant, commit.clone())).map(|e| {
            e.used = tick;
            e.table.clone()
        });
        (hit, epoch)
    }

    /// Keeps `table` for `commit` unless the tenant was forgotten since `epoch` was read or an
    /// entry is already there (then that entry is returned, so every caller shares one table).
    pub(crate) fn insert(
        &self,
        tenant: TenantId,
        commit: &CommitId,
        epoch: u64,
        table: ScopeTable,
    ) -> ScopeTable {
        let mut g = self.lock();
        if g.epoch(tenant) != epoch {
            return table;
        }
        g.tick += 1;
        let tick = g.tick;
        let key = (tenant, commit.clone());
        if let Some(e) = g.entries.get_mut(&key) {
            e.used = tick;
            return e.table.clone();
        }
        while g.entries.keys().filter(|(t, _)| *t == tenant).count() >= g.per_tenant {
            g.evict_lru(Some(tenant));
        }
        while g.entries.len() >= g.capacity {
            g.evict_lru(None);
        }
        g.entries.insert(
            key,
            Entry {
                used: tick,
                table: table.clone(),
            },
        );
        table
    }

    /// Drops every entry of `tenant` and refuses inserts from loads that began before this call.
    /// Called around a purge; other tenants' entries are untouched.
    pub fn forget_tenant(&self, tenant: TenantId) {
        let mut g = self.lock();
        g.entries.retain(|(t, _), _| *t != tenant);
        *g.epochs.entry(tenant).or_insert(0) += 1;
    }

    /// Entries held now (all tenants).
    pub fn len(&self) -> usize {
        self.lock().entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Entries held now for `tenant`.
    pub fn len_for(&self, tenant: TenantId) -> usize {
        self.lock()
            .entries
            .keys()
            .filter(|(t, _)| *t == tenant)
            .count()
    }
}
