//! The open conflicts of a tenant, read once and carried through a job (spec 0156).
//!
//! A pack cites claims and lists the open conflicts that name them. That used to be one
//! `nodes_by_prop(Conflict, "claims", <claim>)` per candidate claim, about 50 statements a pack.
//! Only open and in-review conflicts can change a pack (`contested_in` and `open_conflicts`
//! both skip the rest), so what is needed is the set of those and, for each claim, which of them
//! name it. [`ConflictReader`] reads that set with two status reads (`open`, `in_review`), keeps
//! it for the builder (so for one job), and brings it up to the head of a later read from the
//! log: the nodes the commits in between changed are read at the head, and each one is dropped
//! from the set and put back when it is an open or in-review conflict there. When the log cannot
//! say (`delta::changed_since` gives up: a merge, a gap, too many nodes) the set is read again.
//!
//! What is kept is ids (conflict to the claims it names, and back), never a record: the records
//! the pack needs are read with one `get_nodes` at the head, so nothing erasable stays in memory
//! and a reader never shows an older text than the store holds. The set is per tenant and per
//! builder; [`ConflictReader::forget_tenant`] drops it.
//!
//! Small cases and big ones read as before. A pack with at most [`SMALL_POOL`] candidate claims
//! reads them one at a time (two statements are no dearer than two status reads), and a tenant
//! with more than [`MAX_OPEN_CONFLICTS`] open conflicts is not kept (the per-claim read is then
//! the cheaper one): the first status read finds that out, and the tenant stays on per-claim reads.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use ko_kernel::{
    ClaimId, CommitId, Conflict, ConflictId, ConflictStatus, KernelType, NodeId, Record, TenantCtx,
    TenantId, TypeName,
};
use ko_store::{Ref, Store};

use crate::PackError;
use crate::build::prop_value;
use crate::delta::changed_since;

/// Candidate claims up to which a pack reads their conflicts one claim at a time.
pub(crate) const SMALL_POOL: usize = 2;
/// Open and in-review conflicts of one tenant kept at most; more, and the tenant is read per claim.
pub(crate) const MAX_OPEN_CONFLICTS: usize = 5_000;

fn is_open(status: &ConflictStatus) -> bool {
    matches!(status, ConflictStatus::Open | ConflictStatus::InReview)
}

/// The open and in-review conflicts of a tenant at `head`, as ids.
struct OpenSet {
    head: CommitId,
    /// Conflict node to the claims it names.
    claims_of: BTreeMap<NodeId, Vec<ClaimId>>,
    /// Claim to the conflict nodes that name it.
    by_claim: HashMap<ClaimId, BTreeSet<NodeId>>,
}

impl OpenSet {
    fn insert(&mut self, rec: &Record<Conflict>) {
        let id = NodeId::from(rec.value.id);
        self.remove(id);
        for claim in &rec.value.claims {
            self.by_claim.entry(*claim).or_default().insert(id);
        }
        self.claims_of.insert(id, rec.value.claims.clone());
    }

    fn remove(&mut self, id: NodeId) {
        if let Some(claims) = self.claims_of.remove(&id) {
            for claim in claims {
                if let Some(set) = self.by_claim.get_mut(&claim) {
                    set.remove(&id);
                    if set.is_empty() {
                        self.by_claim.remove(&claim);
                    }
                }
            }
        }
    }
}

enum Kept {
    Open(OpenSet),
    /// Too many open conflicts (or one that does not decode): this tenant reads per claim.
    Over,
}

/// Tenants kept at most by one [`PackKept`]; past it the least recently used is dropped.
pub const DEFAULT_MAX_TENANTS: usize = 32;

struct Slot {
    kept: Kept,
    used: u64,
}

#[derive(Default)]
struct Inner {
    slots: BTreeMap<TenantId, Slot>,
    /// How often each tenant was forgotten: a reader that took the set out before a forget must
    /// not put it back after it.
    epochs: HashMap<TenantId, u64>,
    tick: u64,
}

/// The kept open-conflict sets of the tenants (spec 0156), the part that can be shared.
pub(crate) struct KeptMap {
    max_tenants: usize,
    inner: Mutex<Inner>,
}

impl Default for KeptMap {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_TENANTS)
    }
}

impl KeptMap {
    pub(crate) fn new(max_tenants: usize) -> Self {
        Self {
            max_tenants: max_tenants.max(1),
            inner: Mutex::default(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn max_tenants(&self) -> usize {
        self.max_tenants
    }

    pub(crate) fn forget_tenant(&self, tenant: TenantId) {
        let mut inner = self.lock();
        inner.slots.remove(&tenant);
        *inner.epochs.entry(tenant).or_default() += 1;
    }

    pub(crate) fn tenants(&self) -> usize {
        self.lock().slots.len()
    }

    /// Open and in-review conflicts kept for `tenant`, if it has a set in place.
    pub(crate) fn open_conflicts(&self, tenant: TenantId) -> Option<usize> {
        match self.lock().slots.get(&tenant).map(|s| &s.kept) {
            Some(Kept::Open(set)) => Some(set.claims_of.len()),
            _ => None,
        }
    }

    fn take(&self, tenant: TenantId) -> (Option<Kept>, u64) {
        let mut inner = self.lock();
        let epoch = inner.epochs.get(&tenant).copied().unwrap_or(0);
        (inner.slots.remove(&tenant).map(|s| s.kept), epoch)
    }

    fn put(&self, tenant: TenantId, kept: Kept, epoch: u64) {
        let mut inner = self.lock();
        if inner.epochs.get(&tenant).copied().unwrap_or(0) != epoch {
            return;
        }
        inner.tick += 1;
        let used = inner.tick;
        inner.slots.insert(tenant, Slot { kept, used });
        while inner.slots.len() > self.max_tenants {
            let Some(oldest) = inner
                .slots
                .iter()
                .min_by_key(|(_, s)| s.used)
                .map(|(t, _)| *t)
            else {
                break;
            };
            inner.slots.remove(&oldest);
        }
    }
}

/// Reads the conflicts that name candidate claims, for one [`crate::PackBuilder`].
#[derive(Default)]
pub(crate) struct ConflictReader {
    /// Always read one claim at a time (the path before spec 0156, kept for tests).
    per_claim: bool,
    /// The builder's own set, used when none is shared with it.
    own: Arc<KeptMap>,
    /// A set shared with other builders ([`crate::PackBuilder::with_kept`], spec 0165).
    shared: Option<Arc<KeptMap>>,
}

tokio::task_local! {
    static AMBIENT: Arc<KeptMap>;
}

/// Runs `future` so that builders made without a shared set keep theirs in `map`.
pub(crate) fn scoped<F: std::future::Future>(
    map: Arc<KeptMap>,
    future: F,
) -> impl std::future::Future<Output = F::Output> {
    AMBIENT.scope(map, future)
}

fn ambient() -> Option<Arc<KeptMap>> {
    AMBIENT.try_with(Arc::clone).ok()
}

impl ConflictReader {
    pub(crate) fn per_claim_only() -> Self {
        Self {
            per_claim: true,
            ..Self::default()
        }
    }

    pub(crate) fn shared(map: Arc<KeptMap>) -> Self {
        Self {
            shared: Some(map),
            ..Self::default()
        }
    }

    /// The set a read uses: the shared one, else the one the calling task runs inside
    /// ([`crate::PackKept::scope`]), else the builder's own.
    fn map(&self) -> Arc<KeptMap> {
        if let Some(shared) = &self.shared {
            return shared.clone();
        }
        ambient().unwrap_or_else(|| self.own.clone())
    }

    /// Drops what is kept for `tenant`.
    pub(crate) fn forget_tenant(&self, tenant: TenantId) {
        self.own.forget_tenant(tenant);
        if let Some(shared) = &self.shared {
            shared.forget_tenant(tenant);
        }
        if let Some(ambient) = ambient() {
            ambient.forget_tenant(tenant);
        }
    }

    /// The conflicts at the commit `head` that name any of `claims` and can matter to a pack
    /// (open or in review), sorted by id. The per-claim path also returns the closed ones; the
    /// caller drops them anyway, so the pack is the same.
    pub(crate) async fn naming(
        &self,
        store: &dyn Store,
        ctx: &TenantCtx,
        head: &CommitId,
        claims: &[ClaimId],
    ) -> Result<Vec<Record<Conflict>>, PackError> {
        let at = Ref::Commit(head.clone());
        let ids = if self.per_claim || claims.len() <= SMALL_POOL {
            None
        } else {
            self.ids_naming(store, ctx, head, claims).await?
        };
        let mut found: BTreeMap<ConflictId, Record<Conflict>> = BTreeMap::new();
        match ids {
            Some(ids) => {
                let ids: Vec<NodeId> = ids.into_iter().collect();
                let nodes = store.get_nodes(ctx, &at, &ids).await?;
                for node in nodes.iter().flatten() {
                    if node.ty.as_str() != Conflict::TYPE {
                        continue;
                    }
                    let rec = Record::<Conflict>::from_node(node)?;
                    if is_open(&rec.value.status)
                        && rec.value.claims.iter().any(|c| claims.contains(c))
                    {
                        found.entry(rec.value.id).or_insert(rec);
                    }
                }
            }
            None => {
                for claim in claims {
                    for rec in conflicts_naming_claim(store, ctx, &at, *claim).await? {
                        found.entry(rec.value.id).or_insert(rec);
                    }
                }
            }
        }
        Ok(found.into_values().collect())
    }

    /// The conflict nodes naming any of `claims` according to the open set at `head`, or `None`
    /// when this tenant is read per claim.
    async fn ids_naming(
        &self,
        store: &dyn Store,
        ctx: &TenantCtx,
        head: &CommitId,
        claims: &[ClaimId],
    ) -> Result<Option<BTreeSet<NodeId>>, PackError> {
        let tenant = ctx.tenant();
        let map = self.map();
        // Taken out while it is brought up to date (no lock across an await); a concurrent
        // caller meanwhile finds none and reads its own. It goes back only if the tenant was
        // not forgotten meanwhile, and a read that fails gives nothing back.
        let (taken, epoch) = map.take(tenant);
        let mut set = match taken {
            Some(Kept::Over) => {
                map.put(tenant, Kept::Over, epoch);
                return Ok(None);
            }
            Some(Kept::Open(mut set)) => {
                if set.head == *head || advance(store, ctx, head, &mut set).await? {
                    Some(set)
                } else {
                    None
                }
            }
            None => None,
        };
        if set.is_none() {
            set = read_open(store, ctx, head).await?;
        }
        let Some(set) = set else {
            map.put(tenant, Kept::Over, epoch);
            return Ok(None);
        };
        let ids: BTreeSet<NodeId> = claims
            .iter()
            .filter_map(|c| set.by_claim.get(c))
            .flatten()
            .copied()
            .collect();
        map.put(tenant, Kept::Open(set), epoch);
        Ok(Some(ids))
    }
}

/// The open and in-review conflicts at `head` (two status reads), or `None` when there are more
/// than [`MAX_OPEN_CONFLICTS`] or one does not decode.
async fn read_open(
    store: &dyn Store,
    ctx: &TenantCtx,
    head: &CommitId,
) -> Result<Option<OpenSet>, PackError> {
    let at = Ref::Commit(head.clone());
    let mut set = OpenSet {
        head: head.clone(),
        claims_of: BTreeMap::new(),
        by_claim: HashMap::new(),
    };
    for status in [ConflictStatus::Open, ConflictStatus::InReview] {
        let nodes = store
            .nodes_by_prop(
                ctx,
                &at,
                &TypeName::new(Conflict::TYPE),
                "status",
                &prop_value(&status)?,
            )
            .await?;
        for node in &nodes {
            let Ok(rec) = Record::<Conflict>::from_node(node) else {
                return Ok(None);
            };
            set.insert(&rec);
        }
        if set.claims_of.len() > MAX_OPEN_CONFLICTS {
            return Ok(None);
        }
    }
    Ok(Some(set))
}

/// Brings `set` from its head to `head` by what the log says changed; `false` when it cannot say
/// (the set is then useless and is read again).
async fn advance(
    store: &dyn Store,
    ctx: &TenantCtx,
    head: &CommitId,
    set: &mut OpenSet,
) -> Result<bool, PackError> {
    let Some(changed) = changed_since(store, ctx, head, &set.head).await? else {
        return Ok(false);
    };
    let nodes = store
        .get_nodes(ctx, &Ref::Commit(head.clone()), &changed)
        .await?;
    for (id, node) in changed.iter().zip(&nodes) {
        set.remove(*id);
        if let Some(node) = node
            && node.ty.as_str() == Conflict::TYPE
        {
            let Ok(rec) = Record::<Conflict>::from_node(node) else {
                return Ok(false);
            };
            if is_open(&rec.value.status) {
                set.insert(&rec);
            }
        }
    }
    set.head = head.clone();
    Ok(set.claims_of.len() <= MAX_OPEN_CONFLICTS)
}

/// The conflicts (of any status) at `at` that name `claim`: one read.
pub(crate) async fn conflicts_naming_claim(
    store: &dyn Store,
    ctx: &TenantCtx,
    at: &Ref,
    claim: ClaimId,
) -> Result<Vec<Record<Conflict>>, PackError> {
    let nodes = store
        .nodes_by_prop(
            ctx,
            at,
            &TypeName::new(Conflict::TYPE),
            "claims",
            &prop_value(&claim)?,
        )
        .await?;
    let mut out = Vec::with_capacity(nodes.len());
    for node in &nodes {
        out.push(Record::<Conflict>::from_node(node)?);
    }
    Ok(out)
}
