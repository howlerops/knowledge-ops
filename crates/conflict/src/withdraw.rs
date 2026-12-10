//! Conflicts whose claims were retracted (erasure, correction).

use chrono::{DateTime, Utc};
use ko_graph::Graph;
use ko_kernel::{
    BranchName, Cause, Claim, ClaimId, ClaimStatus, Conflict, ConflictId, ConflictStatus,
    KernelType, Question, QuestionId, QuestionStatus, Record, SPAWNED_BY, TenantCtx,
};
use ko_store::{Commit, Ref};

use crate::{ConflictError, WITHDRAWN_REASON};

/// Name of the Conflict node prop that says why a conflict was closed without a decision.
pub const CLOSED_REASON_PROP: &str = "closed_reason";

/// What [`crate::ConflictEngine::close_withdrawn`] changed.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Withdrawn {
    /// Conflicts left with fewer than two living sides, now `Dismissed` with
    /// `closed_reason` = [`WITHDRAWN_REASON`] and no resolution (nobody decided).
    pub closed: Vec<ConflictId>,
    /// Follow-up questions of those conflicts that were still open, now `Dropped`.
    pub questions: Vec<QuestionId>,
    /// Open conflicts that lost a retracted claim and stay open with two or more sides.
    pub narrowed: Vec<ConflictId>,
    /// The commit to settle: the withdrawal's, or when there was none the sweep's last. `None`
    /// when nothing changed. A sweep commit made in the same pass as a withdrawal is only in
    /// `sweep.commits`.
    pub commit: Option<Commit>,
    /// What the settle-time sweep did (see [`crate::ConflictEngine::sweep`]); filled by
    /// `close_withdrawn` only.
    pub sweep: crate::Sweep,
}

pub(crate) async fn close_withdrawn(
    graph: &Graph,
    ctx: &TenantCtx,
    branch: &BranchName,
    now: DateTime<Utc>,
) -> Result<Withdrawn, ConflictError> {
    graph.system_store(ctx)?;
    let view = graph.view(ctx, &Ref::Branch(branch.clone())).await?;
    let mut tx = graph.tx_at(ctx, branch, view.commit()).await?;
    let mut out = Withdrawn::default();

    for conflict in view.records::<Conflict>().await? {
        let conflict = conflict.into_inner();
        if !matches!(
            conflict.value.status,
            ConflictStatus::Open | ConflictStatus::InReview
        ) {
            continue;
        }
        let mut living: Vec<ClaimId> = Vec::new();
        for id in &conflict.value.claims {
            let claim = view.record::<Claim>((*id).into()).await?;
            if claim.is_some_and(|c| c.value.status != ClaimStatus::Retracted) {
                living.push(*id);
            }
        }
        if living.len() == conflict.value.claims.len() {
            continue;
        }
        let id = conflict.value.id;
        if living.len() >= 2 {
            let mut narrowed: Record<Conflict> = conflict;
            narrowed.value.claims = living;
            tx.put(narrowed)?;
            out.narrowed.push(id);
            continue;
        }
        // Fewer than two sides: nothing left to disagree about, and nobody decided.
        let mut node = {
            let mut closed: Record<Conflict> = conflict;
            closed.value.status = ConflictStatus::Dismissed;
            closed.to_node()?
        };
        node.props.insert(
            CLOSED_REASON_PROP.to_owned(),
            serde_json::json!(WITHDRAWN_REASON),
        );
        tx.put_node(node)?;
        out.closed.push(id);
        for (_, node) in view.inn(id.into(), Some(SPAWNED_BY)).await? {
            if node.ty.as_str() != Question::TYPE {
                continue;
            }
            let mut q: Record<Question> = Record::from_node(&node.into_inner())?;
            if matches!(q.value.status, QuestionStatus::Open | QuestionStatus::Asked) {
                q.value.status = QuestionStatus::Dropped;
                out.questions.push(q.value.id);
                tx.put(q)?;
            }
        }
    }

    if tx.is_empty() {
        return Ok(out);
    }
    out.commit = Some(
        tx.commit_at(
            Cause::System {
                job: "conflict-withdraw".to_owned(),
            },
            &format!(
                "close {} conflict(s) whose side was withdrawn",
                out.closed.len()
            ),
            Vec::new(),
            now,
        )
        .await?,
    );
    Ok(out)
}
