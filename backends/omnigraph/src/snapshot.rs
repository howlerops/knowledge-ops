//! Immutable graph state at one commit, plus diffing and integrity checks.
//!
//! Mirror of `crates/store/src/snapshot.rs` (crate-private there). Keep the two in step; the conformance
//! kit is what proves they agree.

use std::collections::{BTreeMap, BTreeSet};

use ko_kernel::{Edge, EdgeId, Node, NodeId};

use ko_store::{Change, DiffEntry, Item, ItemValue, StoreError};

#[derive(Debug, Clone, Default)]
pub(crate) struct Snapshot {
    pub nodes: BTreeMap<NodeId, Node>,
    pub edges: BTreeMap<EdgeId, Edge>,
}

impl Snapshot {
    pub fn apply(&mut self, changes: &[Change]) {
        for c in changes {
            match c {
                Change::PutNode(n) => {
                    self.nodes.insert(n.id, n.clone());
                }
                Change::DeleteNode(id) => {
                    self.nodes.remove(id);
                }
                Change::PutEdge(e) => {
                    self.edges.insert(e.id, e.clone());
                }
                Change::DeleteEdge(id) => {
                    self.edges.remove(id);
                }
            }
        }
    }

    /// Every edge must have both endpoints present.
    pub fn check_integrity(&self) -> Result<(), StoreError> {
        for e in self.edges.values() {
            for end in [e.from, e.to] {
                if !self.nodes.contains_key(&end) {
                    return Err(StoreError::DanglingEdge {
                        edge: e.id,
                        missing: end,
                    });
                }
            }
        }
        Ok(())
    }

    /// Entries for every item whose value differs, nodes first, sorted by id.
    pub fn diff(&self, to: &Snapshot) -> Vec<DiffEntry> {
        let mut out = Vec::new();
        let ids: BTreeSet<NodeId> = self.nodes.keys().chain(to.nodes.keys()).copied().collect();
        for id in ids {
            let (b, a) = (self.nodes.get(&id), to.nodes.get(&id));
            if b != a {
                out.push(DiffEntry {
                    item: Item::Node(id),
                    before: b.cloned().map(ItemValue::Node),
                    after: a.cloned().map(ItemValue::Node),
                });
            }
        }
        let ids: BTreeSet<EdgeId> = self.edges.keys().chain(to.edges.keys()).copied().collect();
        for id in ids {
            let (b, a) = (self.edges.get(&id), to.edges.get(&id));
            if b != a {
                out.push(DiffEntry {
                    item: Item::Edge(id),
                    before: b.cloned().map(ItemValue::Edge),
                    after: a.cloned().map(ItemValue::Edge),
                });
            }
        }
        out
    }
}

/// The change list that turns the diff's `before` side into its `after` side.
pub(crate) fn changes_from_diff(entries: &[DiffEntry]) -> Vec<Change> {
    entries
        .iter()
        .map(|e| match (&e.item, &e.after) {
            (_, Some(ItemValue::Node(n))) => Change::PutNode(n.clone()),
            (_, Some(ItemValue::Edge(x))) => Change::PutEdge(x.clone()),
            (Item::Node(id), None) => Change::DeleteNode(*id),
            (Item::Edge(id), None) => Change::DeleteEdge(*id),
        })
        .collect()
}
