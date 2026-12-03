use std::collections::BTreeMap;

use ko_kernel::NodeId;

const K: f32 = 60.0;

/// Reciprocal rank fusion of ranked id lists (k = 60). An id's score is the sum of
/// `1 / (60 + rank)` over the lists it appears in (rank from 1; a repeat within one list
/// counts once, at its first position). Best first; ties break by id so the result is
/// deterministic.
pub fn rrf(lists: &[Vec<NodeId>], limit: usize) -> Vec<(NodeId, f32)> {
    let mut scores: BTreeMap<NodeId, f32> = BTreeMap::new();
    for list in lists {
        let mut seen: Vec<NodeId> = Vec::with_capacity(list.len());
        for id in list {
            if seen.contains(id) {
                continue;
            }
            seen.push(*id);
            let rank = seen.len() as f32;
            *scores.entry(*id).or_insert(0.0) += 1.0 / (K + rank);
        }
    }
    let mut out: Vec<(NodeId, f32)> = scores.into_iter().collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    out.truncate(limit);
    out
}
