//! Blanking the resolution notes a person typed (spec 0072).

use chrono::{DateTime, Utc};
use ko_graph::{ERASED_STATEMENT, ErasureMark};
use ko_kernel::{
    BranchName, Cause, CommitId, Conflict, ConflictId, KernelType, NodeId, PersonId, Record,
    TenantCtx,
};
use ko_policy::{Action, Resource};
use ko_store::{Ref, StoreError};

use crate::{ConflictEngine, ConflictError};

const ATTEMPTS: usize = 5;

/// What [`ConflictEngine::erase_person_notes`] blanked. Ids only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NoteErasure {
    /// Conflicts whose resolution note, typed by the person, became `[erased]`.
    pub conflicts: Vec<ConflictId>,
    /// The commit that carries the erasure mark (`None` when nothing was blanked).
    pub commit: Option<CommitId>,
}

impl ConflictEngine {
    /// Replaces with `[erased]` the resolution note of every conflict the person resolved or
    /// dismissed, in one commit with an `ErasureMark`, so the purge rewrites the older stored
    /// versions. The resolution (winner, who, when) and the status stay. Needs `Action::Erase`
    /// (admins) or the system. Idempotent.
    pub async fn erase_person_notes(
        &self,
        ctx: &TenantCtx,
        person: PersonId,
        now: DateTime<Utc>,
    ) -> Result<NoteErasure, ConflictError> {
        let caller = self.graph.view(ctx, &Ref::main()).await?;
        self.graph
            .authorizer()
            .authorize(
                caller.principal(),
                Action::Erase,
                &Resource::of_type(Conflict::TYPE),
                (),
            )
            .map_err(ko_graph::GraphError::from)?;
        let sys = ctx.with_actor(ko_kernel::Actor::System);
        for _ in 0..ATTEMPTS {
            match self.try_erase_notes(&sys, person, now).await {
                Err(ConflictError::Store(StoreError::HeadMoved { .. }))
                | Err(ConflictError::Graph(ko_graph::GraphError::Store(StoreError::HeadMoved {
                    ..
                }))) => {}
                other => return other,
            }
        }
        Err(StoreError::Backend("commit retries exhausted".into()).into())
    }

    async fn try_erase_notes(
        &self,
        sys: &TenantCtx,
        person: PersonId,
        now: DateTime<Utc>,
    ) -> Result<NoteErasure, ConflictError> {
        let view = self.graph.view(sys, &Ref::main()).await?;
        let mut hits: Vec<Record<Conflict>> = Vec::new();
        for rec in view.records::<Conflict>().await? {
            let rec = rec.into_inner();
            if let Some(r) = &rec.value.resolution
                && r.resolved_by == person
                && r.note != ERASED_STATEMENT
            {
                hits.push(rec);
            }
        }
        if hits.is_empty() {
            return Ok(NoteErasure::default());
        }
        let mut tx = self
            .graph
            .tx_at(sys, &BranchName::main(), view.commit())
            .await?;
        let mut out = NoteErasure::default();
        let mut blanked: Vec<NodeId> = Vec::new();
        for mut rec in hits {
            if let Some(r) = &mut rec.value.resolution {
                r.note = ERASED_STATEMENT.to_owned();
            }
            out.conflicts.push(rec.value.id);
            blanked.push(rec.value.id.into());
            tx.put(rec)?;
        }
        tx.put_node(ErasureMark::text(person, blanked, now.timestamp_millis()).to_node()?)?;
        let commit = tx
            .commit_at(
                Cause::Human,
                "erase person's conflict resolution notes",
                Vec::new(),
                now,
            )
            .await?;
        out.commit = Some(commit.id);
        Ok(out)
    }
}
