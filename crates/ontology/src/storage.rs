use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

use ko_kernel::{
    BranchName, CommitId, KernelError, Node, NodeId, Props, TenantCtx, TenantId, TypeName,
};
use ko_store::{ChangeSet, Ref, Store};
use serde::Serialize;
use serde::de::DeserializeOwned;
use uuid::Uuid;

use crate::error::OntologyError;
use crate::model::{ONTOLOGY_RELATION, ONTOLOGY_TYPE, Ontology, RelationDef, TypeDef};

/// Fixed namespace for ontology node ids.
const NAMESPACE: Uuid = Uuid::from_u128(0x6b6f_6f6e_746f_4c6f_6779_0000_0000_0001);

/// Deterministic node id of the type named `name`.
pub fn type_node_id(name: &str) -> NodeId {
    NodeId::from_uuid(Uuid::new_v5(&NAMESPACE, format!("type:{name}").as_bytes()))
}

/// Deterministic node id of the relation named `name`.
pub fn relation_node_id(name: &str) -> NodeId {
    NodeId::from_uuid(Uuid::new_v5(
        &NAMESPACE,
        format!("relation:{name}").as_bytes(),
    ))
}

fn to_props<T: Serialize>(def: &T) -> Result<Props, KernelError> {
    match serde_json::to_value(def).map_err(|e| KernelError::Decode(e.to_string()))? {
        serde_json::Value::Object(m) => Ok(m.into_iter().collect()),
        _ => Err(KernelError::Decode("def is not an object".to_owned())),
    }
}

fn from_props<T: DeserializeOwned>(node: &Node) -> Result<T, KernelError> {
    let map: serde_json::Map<_, _> = node.props.clone().into_iter().collect();
    serde_json::from_value(serde_json::Value::Object(map))
        .map_err(|e| KernelError::Decode(e.to_string()))
}

/// Reads the ontology stored at `at`.
///
/// Cached per `(store, tenant, commit)` (spec 0107): a commit is immutable, so a second load at
/// a commit already read does not touch the store's node reads. A branch or `Ref::main()` is
/// resolved to its commit first (one cheap `resolve`), so a moved head is a different key. The
/// cache is bounded ([`CACHE_CAPACITY`] entries, least recently used first) and never serves
/// one tenant's ontology to another (the tenant is part of the key and of every store read).
///
/// A purge rewrites history in place under unchanged commit ids. Ontology nodes are never named
/// by a purge (they hold no derived text), but a caller that purges should still call
/// `forget_cached` for the tenant so the cache does not depend on that.
pub async fn load(store: &dyn Store, ctx: &TenantCtx, at: &Ref) -> Result<Ontology, OntologyError> {
    let commit = match at {
        Ref::Commit(c) => c.clone(),
        other => store.resolve(ctx, other).await?,
    };
    let key = Key {
        store: store_id(store),
        tenant: ctx.tenant(),
        commit: commit.clone(),
    };
    let (hit, epoch) = cache().get(&key);
    if let Some(ontology) = hit {
        return Ok((*ontology).clone());
    }
    let (ontology, _) = load_nodes(store, ctx, &Ref::Commit(commit)).await?;
    let kept = cache().insert(key, epoch, Arc::new(ontology));
    Ok((*kept).clone())
}

/// Drops every cached ontology of `ctx`'s tenant (all stores). Call it after a purge of that
/// tenant's history.
///
/// Not re-exported yet: `lib.rs` is outside the lane of spec 0107. Whoever owns it adds
/// `forget_cached` to the `pub use storage::{..}` line so the worker can call it after a purge.
#[allow(dead_code)]
pub fn forget_cached(ctx: &TenantCtx) {
    cache().forget_tenant(ctx.tenant());
}

/// Most ontologies kept at once, across tenants.
pub const CACHE_CAPACITY: usize = 256;

/// The address of the store's data, which names the store while it is alive. An ontology is
/// keyed by it so two stores that happen to share a tenant id never share an entry. (A dropped
/// store's address can be reused; the commit id is a hash over the whole history, so an entry
/// for the same tenant and commit id holds the same ontology.)
fn store_id(store: &dyn Store) -> usize {
    std::ptr::from_ref::<dyn Store>(store).cast::<()>() as usize
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    store: usize,
    tenant: TenantId,
    commit: CommitId,
}

struct Cache {
    tick: u64,
    entries: HashMap<Key, (u64, Arc<Ontology>)>,
    epochs: HashMap<TenantId, u64>,
}

impl Cache {
    fn get(&mut self, key: &Key) -> (Option<Arc<Ontology>>, u64) {
        self.tick += 1;
        let tick = self.tick;
        let epoch = self.epochs.get(&key.tenant).copied().unwrap_or(0);
        let hit = self.entries.get_mut(key).map(|(used, o)| {
            *used = tick;
            o.clone()
        });
        (hit, epoch)
    }

    fn insert(&mut self, key: Key, epoch: u64, value: Arc<Ontology>) -> Arc<Ontology> {
        if self.epochs.get(&key.tenant).copied().unwrap_or(0) != epoch {
            return value;
        }
        self.tick += 1;
        if let Some((used, o)) = self.entries.get_mut(&key) {
            *used = self.tick;
            return o.clone();
        }
        while self.entries.len() >= CACHE_CAPACITY {
            let victim = self
                .entries
                .iter()
                .min_by_key(|(_, (used, _))| *used)
                .map(|(k, _)| k.clone());
            match victim {
                Some(k) => self.entries.remove(&k),
                None => break,
            };
        }
        self.entries.insert(key, (self.tick, value.clone()));
        value
    }

    fn forget_tenant(&mut self, tenant: TenantId) {
        self.entries.retain(|k, _| k.tenant != tenant);
        *self.epochs.entry(tenant).or_insert(0) += 1;
    }
}

/// A handle that locks the process-wide cache for one short step (never across an await).
struct CacheHandle;

fn cache() -> CacheHandle {
    CacheHandle
}

static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();

impl CacheHandle {
    fn with<R>(&self, f: impl FnOnce(&mut Cache) -> R) -> R {
        let m = CACHE.get_or_init(|| {
            Mutex::new(Cache {
                tick: 0,
                entries: HashMap::new(),
                epochs: HashMap::new(),
            })
        });
        f(&mut m.lock().unwrap_or_else(|e| e.into_inner()))
    }
    fn get(&self, key: &Key) -> (Option<Arc<Ontology>>, u64) {
        self.with(|c| c.get(key))
    }
    fn insert(&self, key: Key, epoch: u64, value: Arc<Ontology>) -> Arc<Ontology> {
        self.with(|c| c.insert(key, epoch, value))
    }
    fn forget_tenant(&self, tenant: TenantId) {
        self.with(|c| c.forget_tenant(tenant))
    }
}

type Existing = (BTreeMap<String, Node>, BTreeMap<String, Node>);

async fn load_nodes(
    store: &dyn Store,
    ctx: &TenantCtx,
    at: &Ref,
) -> Result<(Ontology, Existing), OntologyError> {
    let mut ontology = Ontology::empty();
    let mut type_nodes = BTreeMap::new();
    for node in store
        .nodes_by_type(ctx, at, &TypeName::new(ONTOLOGY_TYPE))
        .await?
    {
        let def: TypeDef = from_props(&node)?;
        type_nodes.insert(def.name.clone(), node);
        ontology.types.push(def);
    }
    let mut relation_nodes = BTreeMap::new();
    for node in store
        .nodes_by_type(ctx, at, &TypeName::new(ONTOLOGY_RELATION))
        .await?
    {
        let def: RelationDef = from_props(&node)?;
        relation_nodes.insert(def.name.clone(), node);
        ontology.relations.push(def);
    }
    Ok((ontology.sorted(), (type_nodes, relation_nodes)))
}

/// Changes that turn the ontology stored at the branch head into `target`
/// (puts for added/changed defs, deletes for removed ones). Node ids are stable per name.
pub async fn changes_to(
    store: &dyn Store,
    ctx: &TenantCtx,
    branch: &BranchName,
    target: &Ontology,
) -> Result<ChangeSet, OntologyError> {
    let at = Ref::Branch(branch.clone());
    let (current, (type_nodes, relation_nodes)) = load_nodes(store, ctx, &at).await?;
    let mut cs = ChangeSet::new();

    for t in &target.types {
        if current.type_def(&t.name) == Some(t) {
            continue;
        }
        let props = to_props(t)?;
        cs.put_node(put_node(
            type_nodes.get(&t.name),
            type_node_id(&t.name),
            ONTOLOGY_TYPE,
            props,
        ));
    }
    for (name, node) in &type_nodes {
        if target.type_def(name).is_none() {
            cs.delete_node(node.id);
        }
    }
    for r in &target.relations {
        if current.relations.iter().any(|c| c == r) {
            continue;
        }
        let props = to_props(r)?;
        cs.put_node(put_node(
            relation_nodes.get(&r.name),
            relation_node_id(&r.name),
            ONTOLOGY_RELATION,
            props,
        ));
    }
    for (name, node) in &relation_nodes {
        if !target.relations.iter().any(|r| &r.name == name) {
            cs.delete_node(node.id);
        }
    }
    Ok(cs)
}

fn put_node(existing: Option<&Node>, id: NodeId, ty: &str, props: Props) -> Node {
    match existing {
        Some(n) => Node { props, ..n.clone() },
        None => Node {
            id,
            ty: TypeName::new(ty),
            props,
            labels: ko_kernel::LabelSet::empty(),
            scopes: Default::default(),
        },
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use ko_kernel::{Actor, Cause, CommitMeta, Region, TenantId};
    use ko_store::MemoryStore;

    use super::*;

    fn ctx() -> TenantCtx {
        TenantCtx::new(TenantId::new(), Region::new("us-east"), Actor::System)
    }

    fn meta() -> CommitMeta {
        CommitMeta {
            actor: Actor::System,
            cause: Cause::Human,
            message: "m".to_owned(),
            derived_from: vec![],
            at: chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
        }
    }

    fn held(ctx: &TenantCtx) -> usize {
        cache().with(|c| {
            c.entries
                .keys()
                .filter(|k| k.tenant == ctx.tenant())
                .count()
        })
    }

    #[tokio::test]
    async fn forgetting_a_tenant_drops_its_entries_and_stale_inserts_only() {
        let store = MemoryStore::new();
        let (a, b) = (ctx(), ctx());
        for c in [&a, &b] {
            store.create_graph(c, meta()).await.unwrap();
            load(&store, c, &Ref::main()).await.unwrap();
            assert_eq!(held(c), 1);
        }
        // A load that began before the forget cannot insert afterwards.
        let key = Key {
            store: store_id(&store),
            tenant: a.tenant(),
            commit: store.resolve(&a, &Ref::main()).await.unwrap(),
        };
        let (_, epoch) = cache().get(&key);
        forget_cached(&a);
        assert_eq!((held(&a), held(&b)), (0, 1));
        cache().insert(key, epoch, Arc::new(Ontology::empty()));
        assert_eq!(held(&a), 0);
        // The next load fills it again.
        load(&store, &a, &Ref::main()).await.unwrap();
        assert_eq!(held(&a), 1);
    }
}
