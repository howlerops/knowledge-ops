//! Company learning: offered captures, corrections and ratings.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use ko_answer::Outcome;
use ko_graph::{LABEL_CONFIDENTIAL, View};
use ko_kernel::{
    Actor, Cause, Claim, ClaimId, ClaimKind, ClaimObject, ClaimStatus, Label, LabelSet, LogOdds,
    MEMBER_OF, NodeId, PersonId, Record, ScopeId, ScopeKind, Source, SourceContent, SourceId,
    SourceKind, TeamId, TenantCtx,
};
use serde_json::json;

use crate::engine::{ChatEngine, det_id, person_of, retry};
use crate::types::{
    CaptureProposal, ChatError, Feedback, ProposalId, ProposalStatus, Rating, Saved, ThreadRole,
    TurnId,
};

fn confidential_label() -> Result<Label, ChatError> {
    Ok(Label::new(LABEL_CONFIDENTIAL)?)
}

impl ChatEngine {
    /// Where captured statements live: the Tenant scope plus the person's team scopes, as
    /// interview replies are scoped. Never the person's private scope.
    async fn capture_scopes(
        &self,
        view: &View,
        person: PersonId,
    ) -> Result<BTreeSet<ScopeId>, ChatError> {
        let tenant = view
            .scope_for(&ScopeKind::Tenant)
            .ok_or_else(|| ko_graph::GraphError::UnknownScope(ScopeId::new()))?;
        let mut scopes = BTreeSet::from([tenant]);
        for (_, team) in view.out(person.into(), Some(MEMBER_OF)).await? {
            if let Some(scope) = view.scope_for(&ScopeKind::Team(TeamId::from(team.id))) {
                scopes.insert(scope);
            }
        }
        Ok(scopes)
    }

    /// The caller's own proposal, and their role in its thread (a viewer may not act).
    async fn load_proposal(
        &self,
        ctx: &TenantCtx,
        id: ProposalId,
    ) -> Result<Record<CaptureProposal>, ChatError> {
        let person = person_of(ctx)?;
        let view = self.user_view(ctx).await?;
        let rec = view
            .record::<CaptureProposal>(id.into())
            .await?
            .ok_or(ChatError::UnknownProposal(id))?
            .into_inner();
        if rec.value.person != person {
            return Err(ChatError::UnknownProposal(id));
        }
        match self.load_thread(ctx, rec.value.thread).await {
            Ok((_, ThreadRole::Viewer)) => return Err(ChatError::ReadOnly),
            Ok(_) => {}
            Err(ChatError::UnknownThread(_)) => return Err(ChatError::UnknownProposal(id)),
            Err(e) => return Err(e),
        }
        Ok(rec)
    }

    /// Writes the proposal's text as a company Source attributed to its person, and marks the
    /// proposal saved. The caller runs the ingest pipeline on the returned source.
    pub async fn save_capture(
        &self,
        ctx: &TenantCtx,
        proposal: ProposalId,
        confidential: bool,
        now: DateTime<Utc>,
    ) -> Result<Saved, ChatError> {
        let person = person_of(ctx)?;
        let first = self.load_proposal(ctx, proposal).await?;
        if first.value.status != ProposalStatus::Offered {
            return Err(ChatError::AlreadyDecided(proposal));
        }
        retry(|| async {
            let (view, mut tx) = self.begin(ctx, Actor::Person(person)).await?;
            let mut rec = view
                .record::<CaptureProposal>(proposal.into())
                .await?
                .ok_or(ChatError::UnknownProposal(proposal))?
                .into_inner();
            if rec.value.status != ProposalStatus::Offered {
                return Err(ChatError::AlreadyDecided(proposal));
            }
            let mut labels = LabelSet::empty();
            if confidential {
                labels.insert(confidential_label()?);
            }
            let source = SourceId::new();
            tx.add_source(Record {
                value: Source {
                    id: source,
                    kind: SourceKind::Message,
                    uri: None,
                    content: SourceContent::Inline {
                        text: rec.value.text.clone(),
                        language: "en".to_owned(),
                    },
                    author: Some(person),
                    captured_at: now,
                },
                labels,
                scopes: self.capture_scopes(&view, person).await?,
            })?;
            rec.value.status = ProposalStatus::Saved { source };
            tx.put(rec)?;
            let commit = tx
                .commit_at(Cause::Human, "save chat capture", vec![source], now)
                .await?;
            Ok(Saved {
                source,
                claim: None,
                commit,
            })
        })
        .await
    }

    /// Declines an offered capture.
    pub async fn dismiss_capture(
        &self,
        ctx: &TenantCtx,
        proposal: ProposalId,
        now: DateTime<Utc>,
    ) -> Result<(), ChatError> {
        let person = person_of(ctx)?;
        let first = self.load_proposal(ctx, proposal).await?;
        if first.value.status != ProposalStatus::Offered {
            return Err(ChatError::AlreadyDecided(proposal));
        }
        retry(|| async {
            let (view, mut tx) = self.begin(ctx, Actor::Person(person)).await?;
            let mut rec = view
                .record::<CaptureProposal>(proposal.into())
                .await?
                .ok_or(ChatError::UnknownProposal(proposal))?
                .into_inner();
            if rec.value.status != ProposalStatus::Offered {
                return Err(ChatError::AlreadyDecided(proposal));
            }
            rec.value.status = ProposalStatus::Dismissed;
            tx.put(rec)?;
            tx.commit_at(Cause::Human, "dismiss chat capture", Vec::new(), now)
                .await?;
            Ok(())
        })
        .await
    }

    /// "This is wrong": the caller disputes a claim cited in `turn` and says what is right.
    ///
    /// Writes a Source and, in the same commit, a Claim with the disputed claim's subject and
    /// predicate and the correction as its value. Conflict detection (run by the caller on the
    /// returned claim) then opens or extends a conflict; the disputed claim is not changed.
    pub async fn correct(
        &self,
        ctx: &TenantCtx,
        turn: TurnId,
        claim: ClaimId,
        correction: &str,
        confidential: bool,
        now: DateTime<Utc>,
    ) -> Result<Saved, ChatError> {
        let person = person_of(ctx)?;
        let correction = correction.trim();
        if correction.is_empty() {
            return Err(ChatError::EmptyMessage);
        }
        let (turn_rec, _, role) = self.load_turn(ctx, turn).await?;
        if role == ThreadRole::Viewer {
            return Err(ChatError::ReadOnly);
        }
        let cited = matches!(&turn_rec.value.outcome,
            Outcome::Answered(a) if a.citations.iter().any(|c| c.claim == claim));
        if !cited {
            return Err(ChatError::NotCited(claim));
        }
        // The caller must be able to read the disputed claim themselves.
        let disputed = self
            .user_view(ctx)
            .await?
            .record::<Claim>(NodeId::from(claim))
            .await?
            .ok_or(ChatError::NotCited(claim))?
            .into_inner();
        retry(|| async {
            let (view, mut tx) = self.begin(ctx, Actor::Person(person)).await?;
            // The source quotes the disputed statement, so it carries that claim's labels,
            // and, if the claim is restricted to some people, stays in those scopes.
            let mut labels = disputed.labels.clone();
            if confidential {
                labels.insert(confidential_label()?);
            }
            let restricted = disputed.scopes.iter().any(|s| {
                matches!(
                    view.scope_kind(*s),
                    Some(
                        ScopeKind::PersonPrivate(_)
                            | ScopeKind::PersonProfile(_)
                            | ScopeKind::People(_)
                    )
                )
            });
            let scopes = if restricted {
                disputed.scopes.clone()
            } else {
                self.capture_scopes(&view, person).await?
            };
            let flag = labels.contains(&confidential_label()?);
            let source = SourceId::new();
            tx.add_source(Record {
                value: Source {
                    id: source,
                    kind: SourceKind::Message,
                    uri: None,
                    content: SourceContent::Inline {
                        text: format!(
                            "Correction to \"{}\": {correction}",
                            disputed.value.statement
                        ),
                        language: "en".to_owned(),
                    },
                    author: Some(person),
                    captured_at: now,
                },
                labels,
                scopes,
            })?;
            let new_claim = tx.assert_claim(
                Claim {
                    id: ClaimId::new(),
                    subject: disputed.value.subject,
                    predicate: disputed.value.predicate.clone(),
                    object: ClaimObject::Value(json!(correction)),
                    statement: correction.to_owned(),
                    kind: ClaimKind::Fact,
                    status: ClaimStatus::Active,
                    belief: LogOdds::ZERO,
                    confidential: flag,
                    asserted_at: now,
                },
                &[source],
                Some(person),
                &[],
            )?;
            let commit = tx
                .commit_at(Cause::Human, "chat correction", vec![source], now)
                .await?;
            Ok(Saved {
                source,
                claim: Some(new_claim),
                commit,
            })
        })
        .await
    }

    /// One rating per (turn, person); rating again replaces it. Owner and participants only.
    pub async fn rate(
        &self,
        ctx: &TenantCtx,
        turn: TurnId,
        rating: Rating,
        comment: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<(), ChatError> {
        let person = person_of(ctx)?;
        let (turn_rec, thread, role) = self.load_turn(ctx, turn).await?;
        if role == ThreadRole::Viewer {
            return Err(ChatError::ReadOnly);
        }
        let comment = comment
            .map(|c| c.trim().to_owned())
            .filter(|c| !c.is_empty());
        let comment = &comment;
        let thread_id = turn_rec.value.thread;
        let _ = thread;
        retry(move || async move {
            let (view, mut tx) = self.begin(ctx, Actor::Person(person)).await?;
            let rec = view
                .record::<crate::types::Thread>(thread_id.into())
                .await?
                .ok_or(ChatError::UnknownThread(thread_id))?
                .into_inner();
            let scope = Self::thread_scope(&view, &rec)?;
            tx.put(
                Record::new(Feedback {
                    id: det_id("feedback", &format!("{turn}:{person}")),
                    thread: thread_id,
                    turn,
                    person,
                    rating,
                    comment: comment.clone(),
                    at: now,
                })
                .with_scope(scope),
            )?;
            tx.commit_at(Cause::Human, "rate chat turn", Vec::new(), now)
                .await?;
            Ok(())
        })
        .await
    }
}
