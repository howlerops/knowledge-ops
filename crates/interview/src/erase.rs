//! Blanking what an interviewee's sessions hold (spec 0072).
//!
//! An interview's transcript keeps an interviewee turn as a source id only (the words are in
//! the source, which the person's erasure already shredded) and an interviewer turn as text,
//! which quotes and paraphrases what the person said. This blanks every interviewer text of
//! the sessions the person was interviewed in, in one commit with an `ErasureMark`, so the
//! purge rewrites the older stored versions too.

use chrono::{DateTime, Utc};
use ko_graph::{ERASED_STATEMENT, ErasureMark, Graph};
use ko_kernel::{
    Actor, BranchName, Cause, CommitId, Interview, InterviewId, KernelType, NodeId, PersonId,
    TenantCtx, TypeName,
};
use ko_policy::{Action, Resource};
use ko_store::{Ref, StoreError};
use serde_json::Value;

use crate::error::InterviewError;

const ATTEMPTS: usize = 5;
/// Free-text props of an interview node that may hold what the person said.
const TEXT_PROPS: &[&str] = &["summary", "summaries"];

/// What [`erase_person_interviews`] blanked. Ids and counts only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InterviewErasure {
    /// Interviews in which the person is the interviewee and something was blanked.
    pub interviews: Vec<InterviewId>,
    /// Transcript turns blanked (the interviewer's messages).
    pub turns: usize,
    /// The commit that carries the erasure mark (`None` when nothing was blanked).
    pub commit: Option<CommitId>,
}

fn blank_value(v: &mut Value) -> bool {
    match v {
        Value::String(s) if s != ERASED_STATEMENT => {
            *s = ERASED_STATEMENT.to_owned();
            true
        }
        Value::Array(items) => items.iter_mut().fold(false, |acc, i| blank_value(i) | acc),
        _ => false,
    }
}

/// Blanks every session in which `person` was the interviewee: the interviewer's messages in
/// the transcript (`speaker` = `interviewer`, `text`) and any summary prop. Ids, times,
/// status, topic, mode, language, the interviewee's source references and edges stay. Needs
/// `Action::Erase` (admins) or the system. Idempotent. Other people's interviews are not touched.
pub async fn erase_person_interviews(
    graph: &Graph,
    ctx: &TenantCtx,
    person: PersonId,
    now: DateTime<Utc>,
) -> Result<InterviewErasure, InterviewError> {
    let caller = graph.view(ctx, &Ref::main()).await?;
    graph.authorizer().authorize(
        caller.principal(),
        Action::Erase,
        &Resource::of_type(Interview::TYPE),
        (),
    )?;
    let sys = ctx.with_actor(Actor::System);
    for _ in 0..ATTEMPTS {
        match attempt(graph, &sys, person, now).await {
            Err(InterviewError::Store(StoreError::HeadMoved { .. }))
            | Err(InterviewError::Graph(ko_graph::GraphError::Store(StoreError::HeadMoved {
                ..
            }))) => {}
            other => return other,
        }
    }
    Err(StoreError::Backend("commit retries exhausted".into()).into())
}

async fn attempt(
    graph: &Graph,
    sys: &TenantCtx,
    person: PersonId,
    now: DateTime<Utc>,
) -> Result<InterviewErasure, InterviewError> {
    let view = graph.view(sys, &Ref::main()).await?;
    let mut hits = Vec::new();
    let mut turns = 0;
    for node in view.nodes_of_type(&TypeName::new(Interview::TYPE)).await? {
        let Some(rec) = view.record::<Interview>(node.id).await? else {
            continue;
        };
        let rec = rec.into_inner();
        if rec.value.interviewee != person {
            continue;
        }
        let mut n = (*node).clone();
        let mut hit = 0;
        if let Some(Value::Array(entries)) = n.props.get_mut("transcript") {
            for entry in entries {
                let interviewer =
                    entry.get("speaker").and_then(Value::as_str) == Some("interviewer");
                if interviewer
                    && let Some(text) = entry.get_mut("text")
                    && blank_value(text)
                {
                    hit += 1;
                }
            }
        }
        for key in TEXT_PROPS {
            if let Some(v) = n.props.get_mut(*key)
                && blank_value(v)
            {
                hit += 1;
            }
        }
        if hit > 0 {
            turns += hit;
            hits.push((rec.value.id, n));
        }
    }
    if hits.is_empty() {
        return Ok(InterviewErasure::default());
    }
    let mut tx = graph.tx_at(sys, &BranchName::main(), view.commit()).await?;
    let mut out = InterviewErasure {
        turns,
        ..InterviewErasure::default()
    };
    let mut blanked: Vec<NodeId> = Vec::new();
    for (id, n) in hits {
        out.interviews.push(id);
        blanked.push(n.id);
        tx.put_node(n)?;
    }
    tx.put_node(ErasureMark::text(person, blanked, now.timestamp_millis()).to_node()?)?;
    let commit = tx
        .commit_at(
            Cause::Human,
            "erase person's interview text",
            Vec::new(),
            now,
        )
        .await?;
    out.commit = Some(commit.id);
    Ok(out)
}
