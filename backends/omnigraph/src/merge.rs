//! Pure three-way merge over snapshots (spec rule 9).
//!
//! Mirror of `crates/store/src/merge.rs` (crate-private there). Keep the two in step; the conformance
//! kit is what proves they agree.

use std::collections::{BTreeSet, HashMap};

use ko_kernel::{Edge, EdgeId, Label, LabelSet, Node, NodeId, Props, ScopeId};

use crate::snapshot::Snapshot;
use ko_store::{Choice, Item, ItemValue, MergeConflict, StoreError};

/// Either a merged snapshot or the unresolved conflicts (sorted by item).
pub(crate) enum Merge {
    Clean(Snapshot),
    Conflicts(Vec<MergeConflict>),
}

/// Take whichever side changed, if the decision needs no field-level merge.
fn trivial<T: PartialEq + Clone>(b: Option<&T>, o: Option<&T>, t: Option<&T>) -> Option<Option<T>> {
    if o == t || t == b {
        Some(o.cloned())
    } else if o == b {
        Some(t.cloned())
    } else {
        None
    }
}

fn merge_set<T: Ord + Clone>(b: &BTreeSet<T>, o: &BTreeSet<T>, t: &BTreeSet<T>) -> BTreeSet<T> {
    let mut out: BTreeSet<T> = b.clone();
    for x in o.symmetric_difference(b).chain(t.symmetric_difference(b)) {
        // An element is only added (absent from base) or only removed (present in base).
        if b.contains(x) {
            out.remove(x);
        } else {
            out.insert(x.clone());
        }
    }
    out
}

/// Err(fields) lists conflicting prop keys; an empty list is a whole-item conflict.
fn merge_node(b: Option<&Node>, o: &Node, t: &Node) -> Result<Node, Vec<String>> {
    let ty = trivial(b.map(|n| &n.ty), Some(&o.ty), Some(&t.ty))
        .flatten()
        .ok_or_else(Vec::new)?;

    let empty = Props::new();
    let bp = b.map_or(&empty, |n| &n.props);
    let keys: BTreeSet<&String> = bp
        .keys()
        .chain(o.props.keys())
        .chain(t.props.keys())
        .collect();
    let mut props = Props::new();
    let mut conflicts = Vec::new();
    for k in keys {
        match trivial(bp.get(k), o.props.get(k), t.props.get(k)) {
            Some(Some(v)) => {
                props.insert(k.clone(), v);
            }
            Some(None) => {}
            None => conflicts.push(k.clone()),
        }
    }
    if !conflicts.is_empty() {
        return Err(conflicts);
    }

    let labels_of = |n: Option<&Node>| -> BTreeSet<Label> {
        n.map(|n| n.labels.iter().cloned().collect())
            .unwrap_or_default()
    };
    let labels = merge_set(&labels_of(b), &labels_of(Some(o)), &labels_of(Some(t)));
    let no_scopes: BTreeSet<ScopeId> = BTreeSet::new();
    let scopes = merge_set(b.map_or(&no_scopes, |n| &n.scopes), &o.scopes, &t.scopes);

    Ok(Node {
        id: o.id,
        ty,
        props,
        labels: LabelSet::from_labels(labels),
        scopes,
    })
}

fn item_value(v: &Option<ItemValue>) -> Option<&ItemValue> {
    v.as_ref()
}

fn custom<T>(
    item: Item,
    value: &Option<ItemValue>,
    pick: impl Fn(&ItemValue) -> Option<&T>,
    id_of: impl Fn(&T) -> Item,
) -> Result<Option<T>, StoreError>
where
    T: Clone,
{
    match item_value(value) {
        None => Ok(None),
        Some(v) => match pick(v) {
            Some(x) if id_of(x) == item => Ok(Some(x.clone())),
            _ => Err(StoreError::Backend(format!(
                "custom resolution does not match item {item:?}"
            ))),
        },
    }
}

fn pick<T: Clone>(
    choice: &Choice,
    o: Option<&T>,
    t: Option<&T>,
    custom: impl FnOnce(&Option<ItemValue>) -> Result<Option<T>, StoreError>,
) -> Result<Option<T>, StoreError> {
    match choice {
        Choice::Ours => Ok(o.cloned()),
        Choice::Theirs => Ok(t.cloned()),
        Choice::Custom(v) => custom(v),
    }
}

pub(crate) fn three_way(
    base: &Snapshot,
    ours: &Snapshot,
    theirs: &Snapshot,
    resolutions: &HashMap<Item, Choice>,
) -> Result<Merge, StoreError> {
    let mut merged = Snapshot::default();
    let mut conflicts: Vec<MergeConflict> = Vec::new();

    let node_ids: BTreeSet<NodeId> = base
        .nodes
        .keys()
        .chain(ours.nodes.keys())
        .chain(theirs.nodes.keys())
        .copied()
        .collect();
    for id in node_ids {
        let (b, o, t) = (
            base.nodes.get(&id),
            ours.nodes.get(&id),
            theirs.nodes.get(&id),
        );
        let item = Item::Node(id);
        let value: Option<Node> = if let Some(v) = trivial(b, o, t) {
            v
        } else {
            let fields = match (o, t) {
                (Some(on), Some(tn)) => match merge_node(b, on, tn) {
                    Ok(n) => {
                        merged.nodes.insert(id, n);
                        continue;
                    }
                    Err(fields) => fields,
                },
                _ => Vec::new(),
            };
            match resolutions.get(&item) {
                Some(choice) => pick(choice, o, t, |v| {
                    custom(
                        item,
                        v,
                        |x| match x {
                            ItemValue::Node(n) => Some(n),
                            ItemValue::Edge(_) => None,
                        },
                        |n: &Node| Item::Node(n.id),
                    )
                })?,
                None => {
                    conflicts.push(MergeConflict {
                        item,
                        base: b.cloned().map(ItemValue::Node),
                        ours: o.cloned().map(ItemValue::Node),
                        theirs: t.cloned().map(ItemValue::Node),
                        fields,
                    });
                    continue;
                }
            }
        };
        if let Some(n) = value {
            merged.nodes.insert(id, n);
        }
    }

    let edge_ids: BTreeSet<EdgeId> = base
        .edges
        .keys()
        .chain(ours.edges.keys())
        .chain(theirs.edges.keys())
        .copied()
        .collect();
    for id in edge_ids {
        let (b, o, t) = (
            base.edges.get(&id),
            ours.edges.get(&id),
            theirs.edges.get(&id),
        );
        let item = Item::Edge(id);
        let value: Option<Edge> = if let Some(v) = trivial(b, o, t) {
            v
        } else {
            match resolutions.get(&item) {
                Some(choice) => pick(choice, o, t, |v| {
                    custom(
                        item,
                        v,
                        |x| match x {
                            ItemValue::Edge(e) => Some(e),
                            ItemValue::Node(_) => None,
                        },
                        |e: &Edge| Item::Edge(e.id),
                    )
                })?,
                None => {
                    conflicts.push(MergeConflict {
                        item,
                        base: b.cloned().map(ItemValue::Edge),
                        ours: o.cloned().map(ItemValue::Edge),
                        theirs: t.cloned().map(ItemValue::Edge),
                        fields: Vec::new(),
                    });
                    continue;
                }
            }
        };
        if let Some(e) = value {
            merged.edges.insert(id, e);
        }
    }

    if conflicts.is_empty() {
        Ok(Merge::Clean(merged))
    } else {
        // Nodes were visited before edges, each in id order, so this is already sorted.
        conflicts.sort_by_key(|c| c.item);
        Ok(Merge::Conflicts(conflicts))
    }
}
