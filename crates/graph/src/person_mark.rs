//! The person-erased marker (spec 0189).
//!
//! `Graph::erase_person` writes one `PersonErased` node, in a commit of its own on `main` before
//! it erases anything, and every `Tx` that adds a source authored by that person checks for it at
//! the head the commit is pinned to. So a save by (or for) an erased person is refused with
//! `GraphError::PersonErased`, and one that raced the marker loses the head race and is refused
//! when it reads again. The marker holds ids and a time only: label `internal`, no scopes, no
//! top-level string prop (never shown, never embedded). Its id is a v5 of the person id, so a
//! repeated erase finds it instead of adding another.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use ko_kernel::{
    Actor, BranchName, Cause, CommitMeta, KernelType, Label, LabelSet, Node, NodeId, Person,
    PersonId, Props, TenantCtx, TypeName,
};
use ko_policy::{Action, Principal, Resource};
use ko_store::{ChangeSet, Ref, StoreError};
use serde_json::json;
use uuid::Uuid;

use crate::error::GraphError;
use crate::graph::Graph;
use crate::sources::ERASE_MAX_COMMITS;

/// Node type of the marker.
pub const PERSON_ERASED_TYPE: &str = "PersonErased";

const NAMESPACE: Uuid = Uuid::from_u128(0x6b6f_7065_7273_6f6e_6572_6173_0000_0189);

/// The marker's node id for `person`.
pub(crate) fn marker_id(person: PersonId) -> NodeId {
    NodeId::from_uuid(Uuid::new_v5(&NAMESPACE, person.to_string().as_bytes()))
}

fn marker_node(person: PersonId, at: DateTime<Utc>) -> Result<Node, GraphError> {
    let mut props = Props::new();
    props.insert("person".to_owned(), json!([person.to_string()]));
    props.insert("erased_at_ms".to_owned(), json!(at.timestamp_millis()));
    Ok(Node {
        id: marker_id(person),
        ty: TypeName::new(PERSON_ERASED_TYPE),
        props,
        labels: LabelSet::from_labels([Label::new("internal")?]),
        scopes: BTreeSet::new(),
    })
}

impl Graph {
    /// Whether `person` is marked erased at `at` (no authorization: `Tx` runs it at the head
    /// it commits on; callers above use [`Graph::is_person_erased`]).
    pub(crate) async fn person_erased_at(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        person: PersonId,
    ) -> Result<bool, GraphError> {
        Ok(self
            .store
            .get_node(ctx, at, marker_id(person))
            .await?
            .is_some_and(|n| n.ty.as_str() == PERSON_ERASED_TYPE))
    }

    /// Whether `person` is marked erased at the head of `main` (system ctx). The API asks it
    /// before a save and at sign-in; the write itself is refused by `Tx::commit` regardless.
    pub async fn is_person_erased(
        &self,
        ctx: &TenantCtx,
        person: PersonId,
    ) -> Result<bool, GraphError> {
        let store = self.system_store(ctx)?;
        let head = store.resolve(ctx, &Ref::main()).await?;
        self.person_erased_at(ctx, &Ref::Commit(head), person).await
    }

    /// Who may mark a person erased: the person, the system, or a holder of `Action::Erase`.
    pub(crate) fn authorize_mark(
        &self,
        ctx: &TenantCtx,
        principal: &Principal,
        person: PersonId,
    ) -> Result<(), GraphError> {
        if principal.system || matches!(ctx.actor(), Actor::Person(p) if *p == person) {
            return Ok(());
        }
        self.authorizer.authorize(
            principal,
            Action::Erase,
            &Resource::of_type(Person::TYPE),
            (),
        )?;
        Ok(())
    }

    /// Writes the marker on `main` (one commit, retried on a lost head race, nothing when it is
    /// already there). Returns the commit when one was written. Authorization is the caller's.
    pub(crate) async fn mark_person_erased(
        &self,
        ctx: &TenantCtx,
        person: PersonId,
        now: DateTime<Utc>,
    ) -> Result<Option<ko_kernel::CommitId>, GraphError> {
        let main = BranchName::main();
        for _ in 0..ERASE_MAX_COMMITS {
            let head = self.store.resolve(ctx, &Ref::Branch(main.clone())).await?;
            if self
                .person_erased_at(ctx, &Ref::Commit(head.clone()), person)
                .await?
            {
                return Ok(None);
            }
            let mut changes = ChangeSet::new();
            changes.put_node(marker_node(person, now)?);
            let meta = CommitMeta {
                actor: ctx.actor().clone(),
                cause: Cause::System {
                    job: "erase_person".to_owned(),
                },
                message: format!("person erased {person}: no new sources by this person"),
                derived_from: Vec::new(),
                at: now,
            };
            let (parent_table, epoch) = self.parent_table(ctx, &head);
            let derived = parent_table.and_then(|t| crate::cache::derive_table(&t, &changes));
            match self
                .store
                .commit(ctx, &main, Some(&head), changes, meta)
                .await
            {
                Ok(commit) => {
                    self.note_commit(ctx, epoch, &head, &commit, derived);
                    self.text_committed(ctx, &commit).await;
                    return Ok(Some(commit.id));
                }
                Err(StoreError::HeadMoved { .. }) => continue,
                Err(e) => return Err(e.into()),
            }
        }
        let head = self.store.resolve(ctx, &Ref::main()).await?;
        Err(StoreError::HeadMoved {
            expected: head.to_string(),
            actual: head.to_string(),
        }
        .into())
    }

    /// Lifts the marker (system ctx): the person can save again. Restores nothing that was
    /// erased: sources, claims and text stay gone. Returns whether a marker was there. The
    /// way back for a person who was erased by mistake or comes back (re-provisioned).
    pub async fn restore_person(
        &self,
        ctx: &TenantCtx,
        person: PersonId,
        now: DateTime<Utc>,
    ) -> Result<bool, GraphError> {
        let store = self.system_store(ctx)?;
        let main = BranchName::main();
        for _ in 0..ERASE_MAX_COMMITS {
            let head = store.resolve(ctx, &Ref::Branch(main.clone())).await?;
            if !self
                .person_erased_at(ctx, &Ref::Commit(head.clone()), person)
                .await?
            {
                return Ok(false);
            }
            let mut changes = ChangeSet::new();
            changes.delete_node(marker_id(person));
            let meta = CommitMeta {
                actor: ctx.actor().clone(),
                cause: Cause::System {
                    job: "restore_person".to_owned(),
                },
                message: format!("person restored {person}"),
                derived_from: Vec::new(),
                at: now,
            };
            let (parent_table, epoch) = self.parent_table(ctx, &head);
            let derived = parent_table.and_then(|t| crate::cache::derive_table(&t, &changes));
            match store.commit(ctx, &main, Some(&head), changes, meta).await {
                Ok(commit) => {
                    self.note_commit(ctx, epoch, &head, &commit, derived);
                    self.text_committed(ctx, &commit).await;
                    return Ok(true);
                }
                Err(StoreError::HeadMoved { .. }) => continue,
                Err(e) => return Err(e.into()),
            }
        }
        let head = store.resolve(ctx, &Ref::main()).await?;
        Err(StoreError::HeadMoved {
            expected: head.to_string(),
            actual: head.to_string(),
        }
        .into())
    }

    /// The id of the marker node of `person` (for tests and tools that read the store).
    pub fn person_marker_id(person: PersonId) -> NodeId {
        marker_id(person)
    }
}
