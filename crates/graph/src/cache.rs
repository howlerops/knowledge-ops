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

use ko_kernel::{CommitId, KernelType, NodeId, Record, Scope, ScopeId, ScopeKind, TenantId};
use ko_store::{Change, ChangeSet};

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

    /// The tenant's epoch now (see [`ScopeCache::forget_tenant`]). A caller that derives a table
    /// from one it read earlier reads the epoch before that read.
    pub(crate) fn epoch(&self, tenant: TenantId) -> u64 {
        self.lock().epoch(tenant)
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

/// The scope table of the commit that applying `changes` to a commit with table `base` makes,
/// or `None` when equality with a fresh listing cannot be shown from the change set alone (the
/// caller then caches nothing and the next reader lists).
///
/// A fresh listing returns the id and kind of every node of type `Scope`. A change set can alter
/// that set only through a node that is, or becomes, a `Scope` node: a put of a `Scope` node, or
/// a put or delete of a node whose id is in `base`. Everything else leaves the listing as it was.
/// A node id touched by more than one change in the set is not derived (the store's order of
/// folding is not relied on), nor is a `Scope` node that does not decode or whose scope id is
/// not its node id. With no relevant change the same `Arc` is returned, without a copy.
pub(crate) fn derive_table(base: &ScopeTable, changes: &ChangeSet) -> Option<ScopeTable> {
    let scope_ty = Scope::TYPE;
    let mut touched: BTreeMap<NodeId, usize> = BTreeMap::new();
    let mut scope_puts: BTreeMap<NodeId, ScopeKind> = BTreeMap::new();
    for change in &changes.changes {
        if let Change::PutNode(n) = change
            && n.ty.as_str() == scope_ty
        {
            let rec = Record::<Scope>::from_node(n).ok()?;
            if NodeId::from(rec.value.id) != n.id {
                return None;
            }
            scope_puts.insert(n.id, rec.value.kind);
        }
    }
    for change in &changes.changes {
        let id = match change {
            Change::PutNode(n) => n.id,
            Change::DeleteNode(id) => *id,
            _ => continue,
        };
        if scope_puts.contains_key(&id) || base.contains_key(&ScopeId::from(id)) {
            *touched.entry(id).or_insert(0) += 1;
        }
    }
    if touched.is_empty() {
        return Some(base.clone());
    }
    if touched.values().any(|n| *n > 1) {
        return None;
    }
    let mut table: BTreeMap<ScopeId, ScopeKind> = (**base).clone();
    for id in touched.keys() {
        table.remove(&ScopeId::from(*id));
        if let Some(kind) = scope_puts.get(id) {
            table.insert(ScopeId::from(*id), kind.clone());
        }
    }
    Some(Arc::new(table))
}
