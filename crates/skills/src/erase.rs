//! Blanking the skill runs a person started (spec 0072).

use chrono::{DateTime, Utc};
use ko_graph::{ERASED_STATEMENT, ErasureMark};
use ko_kernel::{Actor, BranchName, Cause, CommitId, NodeId, PersonId, TenantCtx, TypeName};
use ko_policy::{Action, Resource};
use ko_store::{Ref, StoreError};
use serde_json::{Value, json};

use crate::engine::SkillEngine;
use crate::error::SkillError;
use crate::types::{ActionOutcome, SkillRun};

const ATTEMPTS: usize = 5;
const RUN_TYPE: &str = "SkillRun";

/// What [`SkillEngine::erase_person_runs`] blanked. Ids only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunErasure {
    /// The `SkillRun` nodes blanked.
    pub runs: Vec<NodeId>,
    /// The commit that carries the erasure mark (`None` when nothing was blanked).
    pub commit: Option<CommitId>,
}

fn e() -> String {
    ERASED_STATEMENT.to_owned()
}

/// The run with its output, every action's arguments and every outcome text replaced. Skill,
/// audience, time, tool names, action names and delivery channels stay.
fn blanked(run: &SkillRun) -> SkillRun {
    let mut r = run.clone();
    r.output = e();
    for a in &mut r.actions {
        a.args = json!(ERASED_STATEMENT);
        a.outcome = match &a.outcome {
            ActionOutcome::Executed(_) => ActionOutcome::Executed(e()),
            ActionOutcome::Refused(_) => ActionOutcome::Refused(e()),
            ActionOutcome::Failed(_) => ActionOutcome::Failed(e()),
        };
    }
    r
}

impl SkillEngine {
    /// Blanks every `SkillRun` the person started (they are its audience): the output, each
    /// action's arguments and each outcome or error text become `[erased]`. One commit with an
    /// `ErasureMark`, so the purge rewrites the older stored versions. Needs `Action::Erase`
    /// (admins) or the system. Idempotent. Other people's runs are not touched.
    pub async fn erase_person_runs(
        &self,
        ctx: &TenantCtx,
        person: PersonId,
        now: DateTime<Utc>,
    ) -> Result<RunErasure, SkillError> {
        let caller = self.graph.view(ctx, &Ref::main()).await?;
        self.graph.authorizer().authorize(
            caller.principal(),
            Action::Erase,
            &Resource::of_type(RUN_TYPE),
            (),
        )?;
        let sys = ctx.with_actor(Actor::System);
        for _ in 0..ATTEMPTS {
            match self.try_erase_runs(&sys, person, now).await {
                Err(SkillError::Store(StoreError::HeadMoved { .. }))
                | Err(SkillError::Graph(ko_graph::GraphError::Store(StoreError::HeadMoved {
                    ..
                }))) => {}
                other => return other,
            }
        }
        Err(StoreError::Backend("commit retries exhausted".into()).into())
    }

    async fn try_erase_runs(
        &self,
        sys: &TenantCtx,
        person: PersonId,
        now: DateTime<Utc>,
    ) -> Result<RunErasure, SkillError> {
        let view = self.graph.view(sys, &Ref::main()).await?;
        let mut hits = Vec::new();
        for node in view.nodes_of_type(&TypeName::new(RUN_TYPE)).await? {
            let props: serde_json::Map<String, Value> = node.props.clone().into_iter().collect();
            let Ok(run) = serde_json::from_value::<SkillRun>(Value::Object(props)) else {
                continue;
            };
            if run.audience != person {
                continue;
            }
            let new = blanked(&run);
            if new != run {
                hits.push(((*node).clone(), new));
            }
        }
        if hits.is_empty() {
            return Ok(RunErasure::default());
        }
        let mut tx = self
            .graph
            .tx_at(sys, &BranchName::main(), view.commit())
            .await?;
        let mut out = RunErasure::default();
        for (mut node, run) in hits {
            let Ok(Value::Object(map)) = serde_json::to_value(&run) else {
                return Err(ko_kernel::KernelError::Decode("not an object".into()).into());
            };
            node.props = map.into_iter().collect();
            out.runs.push(node.id);
            tx.put_node(node)?;
        }
        tx.put_node(
            ErasureMark::text(person, out.runs.clone(), now.timestamp_millis()).to_node()?,
        )?;
        let commit = tx
            .commit_at(Cause::Human, "erase person's skill runs", Vec::new(), now)
            .await?;
        out.commit = Some(commit.id);
        Ok(out)
    }
}
