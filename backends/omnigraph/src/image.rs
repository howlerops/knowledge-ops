//! In-memory image of the `Item` table at one Omnigraph commit (spec 0086, reworked by 0092).
//!
//! A commit never changes, so an image needs no invalidation: it is keyed by the Omnigraph
//! commit id, and a purge builds a new graph with a new handle and so no images at all. What
//! 0092 changed is how one is made. It is no longer all-or-nothing at a row count and no longer
//! rebuilt from a scan after every write: the image of a commit this handle wrote is the image
//! of its parent with the commit's rows replaced (`Image::apply`), which touches no storage.
//!
//! An image holds, besides the rows by key, three maps that make the reads of the store cheap:
//! live nodes by type, live edges by source and live edges by target, each ordered by id, and
//! (built on the first `search_text`) an inverted index from token to the live nodes that
//! contain it. Maps of maps are shared between an image and the one derived from it
//! (`Arc::make_mut` copies only the inner map a change touches), so deriving costs a copy of
//! the outer pointer tables, not of the data.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ko_kernel::{Edge, EdgeId, Node, NodeId, TypeName};
use ko_store::snapshot::Snapshot;
use ko_store::{SearchHit, StoreError};
use serde_json::Value;

use crate::graph::be;

/// Bytes charged per row on top of its strings: the row, its `Arc`s, its entries in the key map
/// and in the type or edge map. Measured against the process's resident size (see the report
/// of spec 0092); deliberately a little high, so that the budget is an upper bound.
const ROW_OVERHEAD: usize = 320;
/// Bytes charged per posting of the text index (a node id) and per distinct token.
const POSTING_BYTES: usize = 16;
const TOKEN_OVERHEAD: usize = 80;

/// One stored `Item` row.
#[derive(Debug)]
pub(crate) struct ItemRow {
    pub kind: String,
    pub ty: String,
    pub from_id: Option<String>,
    pub to_id: Option<String>,
    pub live: bool,
    pub body: String,
}

impl ItemRow {
    /// What this row is charged against the budget, key included.
    pub fn cost(&self, key: &str) -> usize {
        ROW_OVERHEAD
            + key.len()
            + self.kind.len()
            + self.ty.len()
            + self.from_id.as_ref().map_or(0, String::len)
            + self.to_id.as_ref().map_or(0, String::len)
            + self.body.len()
    }

    fn is_node(&self) -> bool {
        self.kind == "n"
    }
}

type Rows = HashMap<Arc<str>, Arc<ItemRow>>;
type ByType = HashMap<String, Arc<BTreeMap<NodeId, Arc<ItemRow>>>>;
type ByNode = HashMap<NodeId, Arc<BTreeMap<EdgeId, Arc<ItemRow>>>>;

fn corrupt(what: &str, key: &str) -> StoreError {
    StoreError::Backend(format!("stored item {key} is malformed: {what}"))
}

fn node_id_of(key: &str) -> Result<NodeId, StoreError> {
    key.strip_prefix("n:")
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| corrupt("not a node key", key))
}

fn edge_id_of(key: &str) -> Result<EdgeId, StoreError> {
    key.strip_prefix("e:")
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| corrupt("not an edge key", key))
}

fn end_of(key: &str, end: &Option<String>) -> Result<NodeId, StoreError> {
    end.as_deref()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| corrupt("edge without a valid endpoint", key))
}

fn tokens(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn collect_strings(v: &Value, out: &mut BTreeSet<String>) {
    match v {
        Value::String(s) => out.extend(tokens(s)),
        Value::Array(a) => a.iter().for_each(|x| collect_strings(x, out)),
        Value::Object(m) => m.values().for_each(|x| collect_strings(x, out)),
        _ => {}
    }
}

/// The tokens of a query: the same split and case rule as the words of a node.
pub(crate) fn query_tokens(text: &str) -> BTreeSet<String> {
    tokens(text)
}

/// The words of a node: every token of every string anywhere in its properties.
fn words_of(node: &Node) -> BTreeSet<String> {
    let mut words = BTreeSet::new();
    node.props
        .values()
        .for_each(|v| collect_strings(v, &mut words));
    words
}

fn words_of_body(key: &str, body: &str) -> Result<BTreeSet<String>, StoreError> {
    let node: Node = serde_json::from_str(body).map_err(|e| be(format!("{key}: {e}")))?;
    Ok(words_of(&node))
}

/// Token -> live nodes that contain it, ascending by id.
#[derive(Clone, Default)]
pub(crate) struct TextIndex {
    post: HashMap<Arc<str>, Arc<Vec<NodeId>>>,
    bytes: usize,
}

impl TextIndex {
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    fn add(&mut self, id: NodeId, words: &BTreeSet<String>) {
        for w in words {
            if let Some(p) = self.post.get_mut(w.as_str()) {
                let v = Arc::make_mut(p);
                if let Err(at) = v.binary_search(&id) {
                    v.insert(at, id);
                    self.bytes += POSTING_BYTES;
                }
            } else {
                self.post
                    .insert(Arc::from(w.as_str()), Arc::new(vec![id]));
                self.bytes += POSTING_BYTES + w.len() + TOKEN_OVERHEAD;
            }
        }
    }

    fn remove(&mut self, id: NodeId, words: &BTreeSet<String>) {
        for w in words {
            let Some(p) = self.post.get_mut(w.as_str()) else {
                continue;
            };
            let v = Arc::make_mut(p);
            if let Ok(at) = v.binary_search(&id) {
                v.remove(at);
                self.bytes = self.bytes.saturating_sub(POSTING_BYTES);
            }
            if v.is_empty() {
                self.post.remove(w.as_str());
                self.bytes = self
                    .bytes
                    .saturating_sub(w.len() + TOKEN_OVERHEAD + POSTING_BYTES);
            }
        }
    }
}

/// Every `Item` row at one Omnigraph commit, and what the reads need to find them.
pub(crate) struct Image {
    rows: Rows,
    types: ByType,
    out: ByNode,
    inc: ByNode,
    bytes: usize,
    text: Mutex<Option<Arc<TextIndex>>>,
    /// Building the text index would not fit the budget: searches scan the nodes instead.
    text_refused: AtomicBool,
}

impl Image {
    /// The image of a table scan. The rows are the stored ones, tombstones included.
    pub fn from_rows(rows: Vec<(String, ItemRow)>) -> Result<Self, StoreError> {
        let mut img = Image {
            rows: HashMap::with_capacity(rows.len()),
            types: HashMap::new(),
            out: HashMap::new(),
            inc: HashMap::new(),
            bytes: 0,
            text: Mutex::new(None),
            text_refused: AtomicBool::new(false),
        };
        for (key, row) in rows {
            let key: Arc<str> = Arc::from(key);
            let row = Arc::new(row);
            img.bytes += row.cost(&key);
            img.index(&key, &row)?;
            img.rows.insert(key, row);
        }
        Ok(img)
    }

    /// Bytes this image is charged: rows, maps and the text index when there is one.
    pub fn bytes(&self) -> usize {
        self.bytes + self.text().map_or(0, |t| t.bytes())
    }

    /// Number of stored rows (live and deleted).
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn text(&self) -> Option<Arc<TextIndex>> {
        self.text.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn index(&mut self, key: &str, row: &Arc<ItemRow>) -> Result<(), StoreError> {
        if !row.live {
            return Ok(());
        }
        if row.is_node() {
            let id = node_id_of(key)?;
            Arc::make_mut(self.types.entry(row.ty.clone()).or_default()).insert(id, row.clone());
        } else {
            let id = edge_id_of(key)?;
            let (from, to) = (end_of(key, &row.from_id)?, end_of(key, &row.to_id)?);
            Arc::make_mut(self.out.entry(from).or_default()).insert(id, row.clone());
            Arc::make_mut(self.inc.entry(to).or_default()).insert(id, row.clone());
        }
        Ok(())
    }

    fn unindex(&mut self, key: &str, row: &ItemRow) -> Result<(), StoreError> {
        if !row.live {
            return Ok(());
        }
        if row.is_node() {
            let id = node_id_of(key)?;
            if let Some(m) = self.types.get_mut(row.ty.as_str()) {
                Arc::make_mut(m).remove(&id);
                if m.is_empty() {
                    self.types.remove(row.ty.as_str());
                }
            }
        } else {
            let id = edge_id_of(key)?;
            for (map, end) in [(&mut self.out, &row.from_id), (&mut self.inc, &row.to_id)] {
                let node = end_of(key, end)?;
                if let Some(m) = map.get_mut(&node) {
                    Arc::make_mut(m).remove(&id);
                    if m.is_empty() {
                        map.remove(&node);
                    }
                }
            }
        }
        Ok(())
    }

    /// The image of the commit that follows this one and replaces `edits` (key -> new row).
    /// What the engine stores for a merge-mode load is exactly this: the rows by key replaced,
    /// everything else as it was.
    pub fn apply(&self, edits: &[(Arc<str>, Arc<ItemRow>)]) -> Result<Image, StoreError> {
        let mut img = Image {
            rows: self.rows.clone(),
            types: self.types.clone(),
            out: self.out.clone(),
            inc: self.inc.clone(),
            bytes: self.bytes,
            text: Mutex::new(None),
            text_refused: AtomicBool::new(self.text_refused.load(Ordering::SeqCst)),
        };
        let mut text = self.text().map(|t| (*t).clone());
        for (key, row) in edits {
            let old = img.rows.insert(Arc::clone(key), Arc::clone(row));
            img.bytes += row.cost(key);
            if let Some(old) = &old {
                img.bytes = img.bytes.saturating_sub(old.cost(key));
                img.unindex(key, old)?;
            }
            img.index(key, row)?;
            if let Some(t) = &mut text {
                if let Some(old) = old.as_ref().filter(|o| o.live && o.is_node()) {
                    t.remove(node_id_of(key)?, &words_of_body(key, &old.body)?);
                }
                if row.live && row.is_node() {
                    t.add(node_id_of(key)?, &words_of_body(key, &row.body)?);
                }
            }
        }
        *img.text.lock().unwrap_or_else(|e| e.into_inner()) = text.map(Arc::new);
        Ok(img)
    }

    // ---- reads -------------------------------------------------------------------------------

    pub fn row(&self, key: &str) -> Option<&Arc<ItemRow>> {
        self.rows.get(key)
    }

    pub fn live_body(&self, key: &str) -> Option<&str> {
        self.rows
            .get(key)
            .filter(|r| r.live)
            .map(|r| r.body.as_str())
    }

    pub fn is_live_node(&self, key: &str) -> bool {
        self.rows.get(key).is_some_and(|r| r.live)
    }

    pub fn nodes_of_type(&self, ty: &str) -> Result<Vec<Node>, StoreError> {
        let Some(m) = self.types.get(ty) else {
            return Ok(Vec::new());
        };
        m.values()
            .map(|r| serde_json::from_str::<Node>(&r.body).map_err(be))
            .collect()
    }

    pub fn edges(
        &self,
        node: NodeId,
        outgoing: bool,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        let map = if outgoing { &self.out } else { &self.inc };
        let Some(m) = map.get(&node) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::with_capacity(m.len());
        for r in m.values() {
            if ty.is_none_or(|t| r.ty == t) {
                out.push(serde_json::from_str::<Edge>(&r.body).map_err(be)?);
            }
        }
        Ok(out)
    }

    /// Every live node and edge.
    pub fn snapshot(&self) -> Result<Snapshot, StoreError> {
        let mut snap = Snapshot::default();
        for r in self.rows.values().filter(|r| r.live) {
            if r.is_node() {
                let n: Node = serde_json::from_str(&r.body).map_err(be)?;
                snap.nodes.insert(n.id, n);
            } else {
                let e: Edge = serde_json::from_str(&r.body).map_err(be)?;
                snap.edges.insert(e.id, e);
            }
        }
        Ok(snap)
    }

    // ---- text search -------------------------------------------------------------------------

    /// Builds the text index (once per image; images derived from this one keep it up to date).
    /// `None` when it would not fit in `room` bytes: the image is then marked, and searches
    /// scan its nodes.
    pub fn ensure_text(&self, room: usize) -> Result<Option<Arc<TextIndex>>, StoreError> {
        if let Some(t) = self.text() {
            return Ok(Some(t));
        }
        if self.text_refused.load(Ordering::SeqCst) {
            return Ok(None);
        }
        let mut post: HashMap<Arc<str>, Vec<NodeId>> = HashMap::new();
        let mut bytes = 0usize;
        for (key, row) in self.rows.iter().filter(|(_, r)| r.live && r.is_node()) {
            let id = node_id_of(key)?;
            for w in words_of_body(key, &row.body)? {
                if let Some(v) = post.get_mut(w.as_str()) {
                    v.push(id);
                    bytes += POSTING_BYTES;
                } else {
                    bytes += POSTING_BYTES + w.len() + TOKEN_OVERHEAD;
                    post.insert(Arc::from(w.as_str()), vec![id]);
                }
            }
            if bytes > room {
                self.text_refused.store(true, Ordering::SeqCst);
                return Ok(None);
            }
        }
        let post = post
            .into_iter()
            .map(|(w, mut v)| {
                v.sort_unstable();
                v.dedup();
                (w, Arc::new(v))
            })
            .collect();
        let built = Arc::new(TextIndex { post, bytes });
        let mut slot = self.text.lock().unwrap_or_else(|e| e.into_inner());
        Ok(Some(Arc::clone(slot.get_or_insert(built))))
    }

    /// Hits for `q` ranked as `MemoryStore` ranks them: the share of the query's tokens that
    /// the node contains, best first, ties by node id. `text` is the index of this image.
    pub fn search_indexed(
        &self,
        text: &TextIndex,
        q: &BTreeSet<String>,
        types: Option<&[TypeName]>,
        limit: usize,
    ) -> Vec<SearchHit> {
        let mut counts: HashMap<NodeId, u32> = HashMap::new();
        for t in q {
            if let Some(p) = text.post.get(t.as_str()) {
                for id in p.iter() {
                    *counts.entry(*id).or_default() += 1;
                }
            }
        }
        let wanted = |id: NodeId| {
            types.is_none_or(|ts| {
                self.rows
                    .get(crate::graph::node_key(id).as_str())
                    .is_some_and(|r| ts.iter().any(|t| t.as_str() == r.ty))
            })
        };
        let hits: Vec<(u32, NodeId)> = counts
            .into_iter()
            .filter(|(id, _)| wanted(*id))
            .map(|(id, n)| (n, id))
            .collect();
        ranked(hits, q.len(), limit)
    }

    /// The same ranking by looking at every live node (no text index).
    pub fn search_scan(
        &self,
        q: &BTreeSet<String>,
        types: Option<&[TypeName]>,
        limit: usize,
    ) -> Result<Vec<SearchHit>, StoreError> {
        let mut hits = Vec::new();
        for (ty, nodes) in &self.types {
            if types.is_some_and(|ts| !ts.iter().any(|t| t.as_str() == ty)) {
                continue;
            }
            for (id, row) in nodes.iter() {
                let words = words_of_body(&crate::graph::node_key(*id), &row.body)?;
                let overlap = q.intersection(&words).count();
                if overlap > 0 {
                    hits.push((overlap as u32, *id));
                }
            }
        }
        Ok(ranked(hits, q.len(), limit))
    }
}

/// Orders `(shared tokens, node)` pairs best first, ties by node id, and keeps `limit`.
fn ranked(mut hits: Vec<(u32, NodeId)>, query_len: usize, limit: usize) -> Vec<SearchHit> {
    let order = |a: &(u32, NodeId), b: &(u32, NodeId)| (Reverse(a.0), a.1).cmp(&(Reverse(b.0), b.1));
    if limit > 0 && hits.len() > limit {
        hits.select_nth_unstable_by(limit - 1, order);
        hits.truncate(limit);
    }
    hits.sort_unstable_by(order);
    hits.truncate(limit);
    hits.into_iter()
        .map(|(n, node)| SearchHit {
            node,
            score: n as f32 / query_len as f32,
        })
        .collect()
}

/// The same ranking over nodes held as values (the engine's snapshot, when no image fits).
pub(crate) fn search_nodes<'a>(
    nodes: impl Iterator<Item = &'a Node>,
    q: &BTreeSet<String>,
    types: Option<&[TypeName]>,
    limit: usize,
) -> Vec<SearchHit> {
    let mut hits = Vec::new();
    for n in nodes {
        if types.is_some_and(|ts| !ts.contains(&n.ty)) {
            continue;
        }
        let overlap = q.intersection(&words_of(n)).count();
        if overlap > 0 {
            hits.push((overlap as u32, n.id));
        }
    }
    ranked(hits, q.len(), limit)
}
