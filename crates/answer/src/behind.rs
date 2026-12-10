//! Packs that are behind (spec 0164, ADR 0018).
//!
//! A pack is rebuilt a short delay after the saves that made it stale, so the answer may find a
//! claim a pack does not know. Decided at read time, from what the answer already holds: a
//! loaded pack, and the claims found for the question. No store write, and one batched read of
//! node types at most (for a Type pack).
//!
//! A pack is **behind** when, among the claims found for this question, there is an active claim
//! about the pack's target that the pack does not cite and that was asserted after the pack was
//! built (`Claim::asserted_at` after `Pack::built_at`; `built_from`, the commit, names no time
//! and a claim names no commit, so the two timestamps are the marker both sides carry). Such a
//! claim is **newer** than the pack. A pack built from the head the claim was saved on cites it
//! (when it is eligible at all), so a rebuilt pack is never behind by this rule, and nothing
//! changes for an answer over current packs.

use std::collections::{BTreeMap, BTreeSet};

use ko_graph::View;
use ko_kernel::{Claim, ClaimId, ClaimObject, NodeId, Pack, PackId, PackTarget};

use crate::types::AnswerError;
use crate::walk::Cand;

/// What the answer found out about its packs.
#[derive(Debug, Default)]
pub(crate) struct Behind {
    /// Packs for which a newer claim was found.
    pub packs: BTreeSet<PackId>,
    /// Claims newer than at least one pack that does not cite them.
    pub newer: BTreeSet<ClaimId>,
}

impl Behind {
    pub fn is_empty(&self) -> bool {
        self.packs.is_empty()
    }
}

/// Which loaded packs are behind a claim in `claims`, and which claims are newer than them.
pub(crate) async fn behind(
    view: &View,
    packs: &[Pack],
    claims: &BTreeMap<ClaimId, Cand>,
) -> Result<Behind, AnswerError> {
    let mut out = Behind::default();
    // The claims a pack could be behind: found for this question and not cited by it.
    let mut subjects_to_type: Option<BTreeMap<NodeId, String>> = None;
    for pack in packs {
        let newer: Vec<&Claim> = claims
            .values()
            .map(|c| &c.claim)
            .filter(|c| c.asserted_at > pack.built_at && !pack.citations.contains(&c.id))
            .collect();
        if newer.is_empty() {
            continue;
        }
        let about: Vec<&Claim> = match &pack.target {
            PackTarget::Tenant | PackTarget::Goal(_) => newer,
            PackTarget::Node(n) => newer.into_iter().filter(|c| names(c, *n)).collect(),
            PackTarget::Type(ty) => {
                if subjects_to_type.is_none() {
                    // One batched read, once, for the subjects of every claim that could matter.
                    let ids: Vec<NodeId> = claims
                        .values()
                        .map(|c| c.claim.subject)
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .collect();
                    let nodes = view.nodes(&ids).await?;
                    subjects_to_type = Some(
                        ids.into_iter()
                            .zip(nodes)
                            .filter_map(|(id, n)| Some((id, n?.ty.as_str().to_owned())))
                            .collect(),
                    );
                }
                let types = subjects_to_type.as_ref();
                newer
                    .into_iter()
                    .filter(|c| {
                        types
                            .and_then(|t| t.get(&c.subject))
                            .is_some_and(|t| t == ty.as_str())
                    })
                    .collect()
            }
        };
        if about.is_empty() {
            continue;
        }
        out.packs.insert(pack.id);
        out.newer.extend(about.iter().map(|c| c.id));
    }
    Ok(out)
}

/// Whether the claim is about the node: its subject, or the node it points at.
fn names(claim: &Claim, node: NodeId) -> bool {
    claim.subject == node || matches!(&claim.object, ClaimObject::Node(o) if *o == node)
}
