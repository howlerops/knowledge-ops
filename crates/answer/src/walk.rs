//! Best-first expansion of the graph from the seeds, through the asker's view only.

use std::collections::{BTreeMap, BTreeSet};

use ko_graph::View;
use ko_kernel::{
    ABOUT, CONTRADICTS, Claim, ClaimId, ClaimStatus, KernelError, Node, NodeId, SUPPORTS,
};
use ko_models::{Embedder, cosine};
use ko_policy::Authorized;

use crate::types::{AnswerConfig, AnswerError};

/// A claim the composer may use.
#[derive(Debug, Clone)]
pub(crate) struct Cand {
    pub claim: Claim,
    pub probability: f64,
    pub priority: f64,
}

pub(crate) fn claim_of(node: &Node) -> Result<Option<Claim>, KernelError> {
    if node.ty.as_str() != "Claim" {
        return Ok(None);
    }
    Ok(Some(ko_kernel::Record::<Claim>::from_node(node)?.value))
}

struct Entry {
    prio: f64,
    seq: u64,
    id: NodeId,
    claim: bool,
}

#[derive(Default)]
struct Frontier {
    entries: Vec<Entry>,
    visited: BTreeSet<NodeId>,
    seq: u64,
}

impl Frontier {
    fn push(&mut self, id: NodeId, prio: f64, claim: bool) {
        if self.visited.insert(id) {
            self.seq += 1;
            self.entries.push(Entry {
                prio,
                seq: self.seq,
                id,
                claim,
            });
        }
    }

    /// Highest priority first; ties go to the earliest discovered.
    fn pop(&mut self) -> Option<Entry> {
        let best = self
            .entries
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.prio.total_cmp(&b.prio).then(b.seq.cmp(&a.seq)))
            .map(|(i, _)| i)?;
        Some(self.entries.swap_remove(best))
    }
}

pub(crate) struct Walker<'a> {
    view: &'a View,
    embedder: &'a dyn Embedder,
    question_vec: Vec<f32>,
    pub claims: BTreeMap<ClaimId, Cand>,
    /// Claims the walk itself reached (seeds, expansions, conflict sides), as opposed to
    /// background claims that packs cite. Only these count towards "enough evidence".
    walked: BTreeSet<ClaimId>,
}

impl<'a> Walker<'a> {
    pub async fn new(
        view: &'a View,
        embedder: &'a dyn Embedder,
        question: &str,
    ) -> Result<Walker<'a>, AnswerError> {
        let mut vecs = embedder.embed(&[question.to_owned()]).await?;
        let question_vec = vecs.pop().unwrap_or_default();
        Ok(Self {
            view,
            embedder,
            question_vec,
            claims: BTreeMap::new(),
            walked: BTreeSet::new(),
        })
    }

    /// Evidence the walk has found for the question: summed relevance*probability of the
    /// claims it reached. Claims only a pack cites are background and never count.
    pub fn sum(&self) -> f64 {
        self.walked
            .iter()
            .filter_map(|id| self.claims.get(id))
            .map(|c| c.priority)
            .sum()
    }

    /// Whether the walk itself reached this claim (not only a pack's citation).
    pub fn is_walked(&self, id: &ClaimId) -> bool {
        self.walked.contains(id)
    }

    /// Like [`Walker::collect`], and the claims count as found by the walk.
    pub async fn collect_walked(&mut self, claims: Vec<Claim>) -> Result<(), AnswerError> {
        let ids: Vec<ClaimId> = claims
            .iter()
            .filter(|c| c.status == ClaimStatus::Active)
            .map(|c| c.id)
            .collect();
        self.collect(claims).await?;
        self.walked.extend(ids);
        Ok(())
    }

    /// Adds Active claims as candidates (existing ones keep their priority).
    pub async fn collect(&mut self, claims: Vec<Claim>) -> Result<(), AnswerError> {
        let mut fresh: Vec<Claim> = Vec::new();
        for c in claims {
            if c.status == ClaimStatus::Active
                && !self.claims.contains_key(&c.id)
                && !fresh.iter().any(|f| f.id == c.id)
            {
                fresh.push(c);
            }
        }
        if !fresh.is_empty() {
            let texts: Vec<String> = fresh.iter().map(|c| c.statement.clone()).collect();
            let vecs = self.embedder.embed(&texts).await?;
            for (c, v) in fresh.into_iter().zip(vecs) {
                let relevance = f64::from(cosine(&self.question_vec, &v)).max(0.0);
                let probability = c.belief.probability();
                self.claims.insert(
                    c.id,
                    Cand {
                        priority: relevance * probability,
                        probability,
                        claim: c,
                    },
                );
            }
        }
        Ok(())
    }

    fn priority_of(&self, id: ClaimId) -> Option<f64> {
        self.claims.get(&id).map(|c| c.priority)
    }

    /// Reads the claim nodes in `nodes` into candidates and queues every new node.
    async fn absorb(
        &mut self,
        frontier: &mut Frontier,
        nodes: Vec<Authorized<Node>>,
        parent_prio: f64,
    ) -> Result<(), AnswerError> {
        let mut claims = Vec::new();
        let mut others = Vec::new();
        for n in &nodes {
            match claim_of(n)? {
                Some(c) => claims.push(c),
                None => others.push(n.id),
            }
        }
        let ids: Vec<ClaimId> = claims
            .iter()
            .filter(|c| c.status == ClaimStatus::Active)
            .map(|c| c.id)
            .collect();
        self.collect_walked(claims).await?;
        for id in ids {
            if let Some(p) = self.priority_of(id) {
                frontier.push(id.into(), p, true);
            }
        }
        for id in others {
            frontier.push(id, parent_prio, false);
        }
        Ok(())
    }

    /// Walks from `seeds` (node, search score).
    pub async fn walk(
        &mut self,
        seeds: &[(Authorized<Node>, f32)],
        config: &AnswerConfig,
    ) -> Result<(), AnswerError> {
        let mut frontier = Frontier::default();
        for (node, score) in seeds {
            match claim_of(node)? {
                Some(c) => {
                    if c.status != ClaimStatus::Active {
                        continue;
                    }
                    let id = c.id;
                    self.collect_walked(vec![c]).await?;
                    if let Some(p) = self.priority_of(id) {
                        frontier.push(id.into(), p, true);
                    }
                }
                None => frontier.push(node.id, f64::from(*score), false),
            }
        }
        // The seeds are always read, before any stopping rule: every claim about a seed
        // entity is a candidate whatever packs already cite. Their expansion still follows
        // best-first below.
        for (node, _) in seeds {
            if claim_of(node)?.is_some() {
                continue;
            }
            let about: Vec<Authorized<Node>> = self
                .view
                .inn(node.id, Some(ABOUT))
                .await?
                .into_iter()
                .map(|x| x.1)
                .collect();
            let mut claims = Vec::new();
            for n in &about {
                if let Some(c) = claim_of(n)? {
                    claims.push(c);
                }
            }
            let ids: Vec<ClaimId> = claims
                .iter()
                .filter(|c| c.status == ClaimStatus::Active)
                .map(|c| c.id)
                .collect();
            self.collect_walked(claims).await?;
            for id in ids {
                if let Some(p) = self.priority_of(id) {
                    frontier.push(id.into(), p, true);
                }
            }
        }
        let mut expansions = 0;
        while expansions < config.max_expansions && self.sum() < config.enough_evidence {
            let Some(entry) = frontier.pop() else { break };
            expansions += 1;
            let mut nodes: Vec<Authorized<Node>> = Vec::new();
            if entry.claim {
                for ty in [SUPPORTS, CONTRADICTS] {
                    nodes.extend(
                        self.view
                            .out(entry.id, Some(ty))
                            .await?
                            .into_iter()
                            .map(|x| x.1),
                    );
                    nodes.extend(
                        self.view
                            .inn(entry.id, Some(ty))
                            .await?
                            .into_iter()
                            .map(|x| x.1),
                    );
                }
                nodes.extend(
                    self.view
                        .out(entry.id, Some(ABOUT))
                        .await?
                        .into_iter()
                        .map(|x| x.1),
                );
            } else {
                nodes.extend(
                    self.view
                        .inn(entry.id, Some(ABOUT))
                        .await?
                        .into_iter()
                        .map(|x| x.1),
                );
            }
            self.absorb(&mut frontier, nodes, entry.prio).await?;
        }
        Ok(())
    }
}
