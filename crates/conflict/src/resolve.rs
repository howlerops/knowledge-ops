//! Resolution of a conflict by a person.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use ko_graph::Graph;
use ko_kernel::{
    BranchName, CONTRADICTS, Cause, Claim, ClaimId, ClaimKind, ClaimStatus, Conflict, ConflictId,
    ConflictStatus, Question, QuestionStatus, Record, Resolution, SPAWNED_BY, SUPERSEDES, ScopeId,
    ScopeKind, TenantCtx,
};
use ko_policy::Action;
use ko_store::{Commit, Ref};

use crate::ConflictError;

pub(crate) async fn resolve(
    graph: &Graph,
    ctx: &TenantCtx,
    branch: &BranchName,
    conflict: ConflictId,
    winner: Option<ClaimId>,
    note: &str,
    now: DateTime<Utc>,
) -> Result<Commit, ConflictError> {
    let view = graph.view(ctx, &Ref::Branch(branch.clone())).await?;
    let record = view
        .record::<Conflict>(conflict.into())
        .await?
        .ok_or(ConflictError::UnknownConflict(conflict))?
        .into_inner();

    // Permission: ResolveConflict on the conflict node.
    let scopes: BTreeMap<ScopeId, ScopeKind> = record
        .scopes
        .iter()
        .filter_map(|s| view.scope_kind(*s).map(|k| (*s, k)))
        .collect();
    graph
        .authorizer()
        .authorize_node(
            view.principal(),
            Action::ResolveConflict,
            &scopes,
            record.to_node()?,
        )
        .map_err(ko_graph::GraphError::from)?;

    // Ownership: the owner or an admin. A non-person principal has no standing here.
    let principal = view.principal();
    let person = principal.person.ok_or(ConflictError::NotOwner)?;
    if let Some(owner) = record.value.owner
        && owner != person
        && !principal.roles.contains(ko_graph::ROLE_ADMIN)
    {
        return Err(ConflictError::NotOwner);
    }
    if !matches!(
        record.value.status,
        ConflictStatus::Open | ConflictStatus::InReview
    ) {
        return Err(ConflictError::AlreadyResolved(conflict));
    }
    if let Some(w) = winner
        && !record.value.claims.contains(&w)
    {
        return Err(ConflictError::NotInConflict(w));
    }

    let mut tx = graph.tx_at(ctx, branch, view.commit()).await?;
    let mut updated = record.clone();
    updated.value.status = if winner.is_some() {
        ConflictStatus::Resolved
    } else {
        ConflictStatus::Dismissed
    };
    updated.value.resolution = Some(Resolution {
        winner,
        note: note.to_owned(),
        resolved_by: person,
        at: now,
    });
    tx.put(updated)?;

    let already: Vec<_> = match winner {
        Some(w) => view
            .out(w.into(), Some(SUPERSEDES))
            .await?
            .into_iter()
            .map(|(e, _)| e.to)
            .collect(),
        None => Vec::new(),
    };
    if let Some(w) = winner {
        for loser in record.value.claims.iter().filter(|c| **c != w) {
            let claim: Record<Claim> = view
                .record::<Claim>((*loser).into())
                .await?
                .ok_or(ConflictError::NotInConflict(*loser))?
                .into_inner();
            let mut claim = claim;
            claim.value.status = ClaimStatus::Superseded;
            tx.put(claim)?;
            if !already.contains(&(*loser).into()) {
                tx.link(SUPERSEDES, w.into(), (*loser).into());
            }
        }
    }

    if let Some(w) = winner {
        // An active claim about the winner's subject that was found to contradict the winner
        // cannot stay current beside it, even if it never joined this conflict: the
        // resolution is applied to it too.
        let winning: Record<Claim> = view
            .record::<Claim>(w.into())
            .await?
            .ok_or(ConflictError::NotInConflict(w))?
            .into_inner();
        let mut others: Vec<_> = view
            .out(w.into(), Some(CONTRADICTS))
            .await?
            .into_iter()
            .map(|(e, _)| e.to)
            .collect();
        others.extend(
            view.inn(w.into(), Some(CONTRADICTS))
                .await?
                .into_iter()
                .map(|(e, _)| e.from),
        );
        others.sort();
        others.dedup();
        for other in others {
            let Some(rec) = view.record::<Claim>(other).await? else {
                continue;
            };
            let mut claim: Record<Claim> = rec.into_inner();
            if claim.value.status != ClaimStatus::Active
                || claim.value.kind != ClaimKind::Fact
                || claim.value.subject != winning.value.subject
                || claim.value.id == w
                || record.value.claims.contains(&claim.value.id)
            {
                continue;
            }
            claim.value.status = ClaimStatus::Superseded;
            let loser = claim.value.id;
            tx.put(claim)?;
            if !already.contains(&loser.into()) {
                tx.link(SUPERSEDES, w.into(), loser.into());
            }
        }
    }

    for (_, node) in view.inn(conflict.into(), Some(SPAWNED_BY)).await? {
        if node.ty.as_str() != "Question" {
            continue;
        }
        let mut q: Record<Question> = Record::from_node(&node.into_inner())?;
        if matches!(q.value.status, QuestionStatus::Open | QuestionStatus::Asked) {
            q.value.status = QuestionStatus::Answered;
            tx.put(q)?;
        }
    }

    let message = match winner {
        Some(w) => format!("resolve conflict {conflict}: {w} stands"),
        None => format!("dismiss conflict {conflict}"),
    };
    Ok(tx
        .commit_at(Cause::Human, &message, Vec::new(), now)
        .await?)
}
