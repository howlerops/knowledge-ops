//! The graph at one commit, as persistent maps.
//!
//! Self-contained on purpose (it names only `ko_kernel` and `im`): `tests/memory_scale.rs`
//! includes this file by path to count shared versus copied entries.
//!
//! Every map is an `im` persistent map, so `State::clone` is O(1) and an edit copies only the
//! path to the changed entry; everything else is shared with the state it was cloned from.
//! Entries are `Arc`'d, so a node that did not change is the same allocation in every commit.
//!
//! * `nodes`, `edges`: the items.
//! * `incident`: node id to the edges that start or end at it (integrity, `edges_from/to`).
//! * `index`: token to the nodes whose string props contain it (`search_text`). The tokens of a
//!   node are always derived from the node held in `nodes`, so there is no per-node token cache
//!   that could outlive a purge.
//! * `by_type`: node type to the ids of the nodes of that type (`nodes_by_type`, spec 0107). It
//!   is kept in step with `nodes` in the two places a node is put or removed, and derived from
//!   the stored node (the type of the node replaced), so it cannot disagree with `nodes`.

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use im::{OrdMap, OrdSet};
use ko_kernel::{Edge, EdgeId, Node, NodeId, TypeName};

/// Lower-cased alphanumeric words of `text`.
pub fn tokens(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn collect_strings(v: &serde_json::Value, out: &mut BTreeSet<String>) {
    match v {
        serde_json::Value::String(s) => out.extend(tokens(s)),
        serde_json::Value::Array(a) => a.iter().for_each(|x| collect_strings(x, out)),
        serde_json::Value::Object(m) => m.values().for_each(|x| collect_strings(x, out)),
        _ => {}
    }
}

/// Searchable tokens of a node: every word of every string value in its props.
pub fn node_tokens(node: &Node) -> BTreeSet<String> {
    let mut words = BTreeSet::new();
    node.props
        .values()
        .for_each(|v| collect_strings(v, &mut words));
    words
}

/// How much of a newer state is the very same allocation as the older one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sharing {
    /// Node and edge entries of the newer state that are the same `Arc` in the older one.
    pub shared_items: usize,
    /// Node and edge entries of the newer state that are new allocations.
    pub copied_items: usize,
    /// Index postings of the newer state that are the same tree as in the older one.
    pub shared_postings: usize,
    /// Index postings of the newer state that were rebuilt.
    pub copied_postings: usize,
}

#[derive(Clone, Default)]
pub struct State {
    nodes: OrdMap<NodeId, Arc<Node>>,
    edges: OrdMap<EdgeId, Arc<Edge>>,
    incident: OrdMap<NodeId, OrdSet<EdgeId>>,
    index: OrdMap<String, OrdSet<NodeId>>,
    by_type: OrdMap<TypeName, OrdSet<NodeId>>,
}

fn add_to<K: Clone + Ord, V: Clone + Ord>(map: &mut OrdMap<K, OrdSet<V>>, key: K, value: V) {
    let mut set = map.get(&key).cloned().unwrap_or_default();
    set.insert(value);
    map.insert(key, set);
}

fn remove_from<K: Clone + Ord, V: Clone + Ord>(map: &mut OrdMap<K, OrdSet<V>>, key: &K, value: &V) {
    if let Some(set) = map.get(key) {
        let mut set = set.clone();
        set.remove(value);
        if set.is_empty() {
            map.remove(key);
        } else {
            map.insert(key.clone(), set);
        }
    }
}

impl State {
    pub fn node(&self, id: NodeId) -> Option<&Arc<Node>> {
        self.nodes.get(&id)
    }

    pub fn edge(&self, id: EdgeId) -> Option<&Arc<Edge>> {
        self.edges.get(&id)
    }

    /// Nodes in id order.
    pub fn nodes(&self) -> impl Iterator<Item = &Arc<Node>> {
        self.nodes.values()
    }

    /// Edges in id order.
    pub fn edges(&self) -> impl Iterator<Item = &Arc<Edge>> {
        self.edges.values()
    }

    /// The nodes of type `ty` in id order. Visits only those nodes (the type index holds their
    /// ids), never the rest of the graph.
    pub fn nodes_of_type<'a>(&'a self, ty: &TypeName) -> impl Iterator<Item = &'a Arc<Node>> + 'a {
        self.by_type
            .get(ty)
            .into_iter()
            .flat_map(|ids| ids.iter())
            .filter_map(|id| self.nodes.get(id))
    }

    /// How many nodes have type `ty`, from the index alone.
    pub fn type_count(&self, ty: &TypeName) -> usize {
        self.by_type.get(ty).map_or(0, |ids| ids.len())
    }

    /// Every type that has at least one node, in order.
    pub fn types(&self) -> impl Iterator<Item = &TypeName> {
        self.by_type.keys()
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn edge_count(&self) -> usize {
        self.edges.len()
    }

    /// Ids of the edges that start or end at `node`, in id order.
    pub fn incident(&self, node: NodeId) -> impl Iterator<Item = EdgeId> + '_ {
        self.incident
            .get(&node)
            .into_iter()
            .flat_map(|s| s.iter().copied())
    }

    pub fn put_node(&mut self, node: Node) {
        self.put_node_arc(Arc::new(node));
    }

    /// Insert or replace a node, updating the index by the difference of the two token sets.
    pub fn put_node_arc(&mut self, node: Arc<Node>) {
        let id = node.id;
        let new_tokens = node_tokens(&node);
        let ty = node.ty.clone();
        let old = self.nodes.insert(id, node);
        match &old {
            Some(o) if o.ty == ty => {}
            Some(o) => {
                remove_from(&mut self.by_type, &o.ty, &id);
                add_to(&mut self.by_type, ty, id);
            }
            None => add_to(&mut self.by_type, ty, id),
        }
        let old_tokens = old.map(|old| node_tokens(&old)).unwrap_or_default();
        for t in old_tokens.difference(&new_tokens) {
            remove_from(&mut self.index, t, &id);
        }
        for t in new_tokens.difference(&old_tokens) {
            add_to(&mut self.index, t.clone(), id);
        }
    }

    pub fn remove_node(&mut self, id: NodeId) {
        if let Some(old) = self.nodes.remove(&id) {
            remove_from(&mut self.by_type, &old.ty, &id);
            for t in node_tokens(&old) {
                remove_from(&mut self.index, &t, &id);
            }
        }
    }

    pub fn put_edge(&mut self, edge: Edge) {
        let id = edge.id;
        if let Some(old) = self.edges.get(&id).cloned() {
            self.unlink(&old);
        }
        add_to(&mut self.incident, edge.from, id);
        add_to(&mut self.incident, edge.to, id);
        self.edges.insert(id, Arc::new(edge));
    }

    pub fn remove_edge(&mut self, id: EdgeId) {
        if let Some(old) = self.edges.remove(&id) {
            self.unlink(&old);
        }
    }

    fn unlink(&mut self, edge: &Edge) {
        remove_from(&mut self.incident, &edge.from, &edge.id);
        remove_from(&mut self.incident, &edge.to, &edge.id);
    }

    /// For every node that holds at least one of `query`'s tokens, how many it holds, in node
    /// id order. Reads the index only; no node is tokenised.
    pub fn overlaps(&self, query: &BTreeSet<String>) -> BTreeMap<NodeId, usize> {
        let mut counts: BTreeMap<NodeId, usize> = BTreeMap::new();
        for t in query {
            if let Some(posting) = self.index.get(t) {
                for id in posting.iter() {
                    *counts.entry(*id).or_default() += 1;
                }
            }
        }
        counts
    }

    /// Every token the index holds, in order (for erasure checks).
    pub fn index_tokens(&self) -> impl Iterator<Item = &String> {
        self.index.keys()
    }

    /// Nodes and edges added or changed from `older` to `self`, as `(old, new)` pairs by id.
    pub fn node_changes<'a>(&'a self, older: &'a State) -> Vec<Pair<'a, Node>> {
        diff_pairs(&older.nodes, &self.nodes)
    }

    pub fn edge_changes<'a>(&'a self, older: &'a State) -> Vec<Pair<'a, Edge>> {
        diff_pairs(&older.edges, &self.edges)
    }

    /// Count how much of `self` is shared with `older` (by allocation identity).
    pub fn sharing_with(&self, older: &State) -> Sharing {
        let mut s = Sharing {
            shared_items: 0,
            copied_items: 0,
            shared_postings: 0,
            copied_postings: 0,
        };
        for (id, n) in &self.nodes {
            match older.nodes.get(id) {
                Some(o) if Arc::ptr_eq(o, n) => s.shared_items += 1,
                _ => s.copied_items += 1,
            }
        }
        for (id, e) in &self.edges {
            match older.edges.get(id) {
                Some(o) if Arc::ptr_eq(o, e) => s.shared_items += 1,
                _ => s.copied_items += 1,
            }
        }
        for (t, p) in &self.index {
            match older.index.get(t) {
                Some(o) if o.ptr_eq(p) => s.shared_postings += 1,
                _ => s.copied_postings += 1,
            }
        }
        s
    }
}

/// An entry before and after: `(old, new)`; one side is `None` for an add or a remove.
pub type Pair<'a, V> = (Option<&'a Arc<V>>, Option<&'a Arc<V>>);

/// Entries that differ between two maps, in key order. Walks only the parts of the two trees
/// that are not the same allocation.
fn diff_pairs<'a, K, V>(old: &'a OrdMap<K, Arc<V>>, new: &'a OrdMap<K, Arc<V>>) -> Vec<Pair<'a, V>>
where
    K: Clone + Ord,
    V: PartialEq,
{
    let mut out = Vec::new();
    for item in old.diff(new) {
        match item {
            im::ordmap::DiffItem::Add(_, v) => out.push((None, Some(v))),
            im::ordmap::DiffItem::Remove(_, v) => out.push((Some(v), None)),
            im::ordmap::DiffItem::Update { old, new } => {
                if *old.1 != *new.1 {
                    out.push((Some(old.1), Some(new.1)));
                }
            }
        }
    }
    out
}
