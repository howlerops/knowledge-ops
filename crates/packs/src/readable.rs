//! Whether a pack may still be shown to a reader (spec 0218).
//!
//! A pack's summary is prose written from its cited claims and the summaries of its open
//! conflicts (which quote both sides). It is rebuilt only after a delay, so after a relabel or
//! an erasure it can hold text its reader may no longer see. [`best_pack`](crate::best_pack)
//! checks only the pack's own profile; a reader also checks this before using the summary.

use ko_graph::View;
use ko_kernel::{Conflict, KernelType, NodeId, Pack, Record};

use crate::PackError;

/// True when `view`'s principal may still read every claim the pack cites, every open
/// conflict it lists and every side of those conflicts, and none of those claims is erased.
/// Reads through the view only: one batched read of the citations and conflicts, then one of
/// the conflicts' sides (each only for what the view has not read already).
pub async fn pack_sources_readable(view: &View, pack: &Pack) -> Result<bool, PackError> {
    let mut ids: Vec<NodeId> = pack.citations.iter().map(|c| (*c).into()).collect();
    ids.extend(pack.open_conflicts.iter().map(|c| NodeId::from(*c)));
    if !view.all_still_readable(&ids).await? {
        return Ok(false);
    }
    if pack.open_conflicts.is_empty() {
        return Ok(true);
    }
    let conflict_ids: Vec<NodeId> = pack.open_conflicts.iter().map(|c| (*c).into()).collect();
    let mut sides: Vec<NodeId> = Vec::new();
    for node in view.nodes(&conflict_ids).await? {
        // Read just above; a node gone in between is not readable.
        let Some(node) = node else { return Ok(false) };
        if node.ty.as_str() != Conflict::TYPE {
            return Ok(false);
        }
        let conflict = Record::<Conflict>::from_node(&node)?;
        for side in conflict.value.claims {
            let id = NodeId::from(side);
            if !sides.contains(&id) {
                sides.push(id);
            }
        }
    }
    Ok(view.all_still_readable(&sides).await?)
}
