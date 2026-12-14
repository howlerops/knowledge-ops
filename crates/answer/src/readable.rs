//! Whether a stored answer may still be used as context for its reader (spec 0218).
//!
//! An answer is text written from claims, conflicts and pack summaries the asker could read
//! when it was given. Shown again to a model (as conversation history, or folded into a
//! conversation's running summary), it may carry text from a file its reader has since lost
//! access to or that was erased. Callers check this before they pass it on.

use std::collections::BTreeSet;

use ko_graph::View;
use ko_kernel::{Conflict, KernelType, NodeId, Pack, Record};
use ko_packs::pack_sources_readable;

use crate::types::{AnswerError, Answered};

/// True when `view`'s principal may still read everything `answered` drew on: every cited
/// claim (none erased), every open conflict it reported and each side of it, and every pack
/// it used together with that pack's own sources ([`pack_sources_readable`]). Reads through
/// the view only, batched where the view allows.
pub async fn answer_sources_readable(
    view: &View,
    answered: &Answered,
) -> Result<bool, AnswerError> {
    let mut ids: Vec<NodeId> = Vec::new();
    let mut seen: BTreeSet<NodeId> = BTreeSet::new();
    let claims = answered.citations.iter().map(|c| NodeId::from(c.claim));
    let conflicts = answered.open_conflicts.iter().map(|c| NodeId::from(*c));
    let packs = answered.packs_used.iter().map(|p| NodeId::from(*p));
    for id in claims.chain(conflicts).chain(packs) {
        if seen.insert(id) {
            ids.push(id);
        }
    }
    if !view.all_still_readable(&ids).await? {
        return Ok(false);
    }
    // Conflict sides, then each pack's own sources.
    let conflict_ids: Vec<NodeId> = answered
        .open_conflicts
        .iter()
        .map(|c| NodeId::from(*c))
        .collect();
    let mut sides: Vec<NodeId> = Vec::new();
    for node in view.nodes(&conflict_ids).await?.into_iter().flatten() {
        if node.ty.as_str() != Conflict::TYPE {
            return Ok(false);
        }
        for side in Record::<Conflict>::from_node(&node)?.value.claims {
            let id = NodeId::from(side);
            if !sides.contains(&id) {
                sides.push(id);
            }
        }
    }
    if !view.all_still_readable(&sides).await? {
        return Ok(false);
    }
    let pack_ids: Vec<NodeId> = answered
        .packs_used
        .iter()
        .map(|p| NodeId::from(*p))
        .collect();
    for node in view.nodes(&pack_ids).await?.into_iter().flatten() {
        if node.ty.as_str() != Pack::TYPE {
            return Ok(false);
        }
        let pack = Record::<Pack>::from_node(&node)?.value;
        if !pack_sources_readable(view, &pack).await? {
            return Ok(false);
        }
    }
    Ok(true)
}
