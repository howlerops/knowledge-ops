//! Sealed sources: opening them for readers and erasing them.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use ko_kernel::{
    Actor, BranchName, Cause, Claim, ClaimId, ClaimStatus, CommitId, CommitMeta, DERIVED_FROM,
    KernelType, Node, NodeId, PersonId, Record, Source, SourceContent, SourceId, TenantCtx,
    TypeName,
};
use ko_policy::{Action, Resource};
use ko_store::{ChangeSet, Ref};
use ko_vault::Sealed;

use crate::error::GraphError;
use crate::graph::Graph;

/// The vault key id under which a source's content is sealed.
pub fn source_key_id(id: SourceId) -> String {
    format!("source:{id}")
}

/// What [`Graph::erase_source`] did.
#[derive(Debug, Clone, PartialEq)]
pub struct Erasure {
    pub source: SourceId,
    /// The source was already erased; nothing was written.
    pub already_erased: bool,
    /// Claims whose only remaining sources are shredded, now `Retracted`. The caller settles
    /// beliefs and packs for these.
    pub retracted_claims: Vec<ClaimId>,
    /// The commit on `main` that recorded the erasure (`None` when already erased).
    pub commit: Option<CommitId>,
}

/// What [`Graph::erase_person`] did, in total.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PersonErasure {
    /// Sources erased by this call.
    pub sources_erased: Vec<SourceId>,
    /// Sources by the person that were already erased.
    pub already_erased: usize,
    pub retracted_claims: Vec<ClaimId>,
    pub commits: Vec<CommitId>,
}

impl Graph {
    /// Returns `node` with Source content opened: `Inline` when the key exists, `Shredded`
    /// when it does not. Other nodes and unsealed sources pass through unchanged.
    pub(crate) async fn open_node(&self, ctx: &TenantCtx, node: Node) -> Result<Node, GraphError> {
        if node.ty.as_str() != Source::TYPE {
            return Ok(node);
        }
        let mut record = Record::<Source>::from_node(&node)?;
        let SourceContent::Sealed { sealed, language } = &record.value.content else {
            return Ok(node);
        };
        let vault = self.vault.as_ref().ok_or(GraphError::VaultMissing)?;
        let key_id = source_key_id(record.value.id);
        let envelope = Sealed::try_from(sealed)?;
        let content = match vault.open(ctx.tenant(), &key_id, &envelope).await? {
            Some(bytes) => SourceContent::Inline {
                text: String::from_utf8(bytes).map_err(|_| ko_vault::VaultError::Corrupt)?,
                language: language.clone(),
            },
            None => SourceContent::Shredded {
                at: vault
                    .shredded_at(ctx.tenant(), &key_id)
                    .await?
                    .unwrap_or(DateTime::UNIX_EPOCH),
            },
        };
        record.value.content = content;
        Ok(record.to_node()?)
    }

    /// Reads a source at `at` with its content opened, for system callers (ingest). Requires a
    /// system ctx (`NotSystem` otherwise): there is no per-reader authorization here. `Ok(None)`
    /// when the node does not exist or is not a Source.
    pub async fn open_source(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        id: SourceId,
    ) -> Result<Option<Record<Source>>, GraphError> {
        let store = self.system_store(ctx)?;
        let Some(node) = store.get_node(ctx, at, id.into()).await? else {
            return Ok(None);
        };
        if node.ty.as_str() != Source::TYPE {
            return Ok(None);
        }
        let node = self.open_node(ctx, node).await?;
        Ok(Some(Record::<Source>::from_node(&node)?))
    }

    /// Erases one source: shreds its key, tombstones it and retracts the claims that no longer
    /// have a living source, in one commit on `main`. Nothing else is removed. Idempotent.
    ///
    /// Requires `Action::Erase` (admins by default policy), or that `ctx` is the source's own
    /// author, or a system ctx. Time travel to before the erasure shows the source as
    /// `Shredded`, never its text: the ciphertext in old commits is unreadable once the key is
    /// gone. Returns the retracted claims so the caller can settle beliefs and packs.
    pub async fn erase_source(
        &self,
        ctx: &TenantCtx,
        id: SourceId,
        now: DateTime<Utc>,
    ) -> Result<Erasure, GraphError> {
        let main = BranchName::main();
        let head = self.store.resolve(ctx, &Ref::Branch(main.clone())).await?;
        let at = Ref::Commit(head.clone());
        let principal = self.principal(ctx, &at).await?;
        let node = self
            .store
            .get_node(ctx, &at, id.into())
            .await?
            .filter(|n| n.ty.as_str() == Source::TYPE)
            .ok_or(GraphError::UnknownSource(id))?;
        let record = Record::<Source>::from_node(&node)?;
        self.authorize_erase(ctx, &principal, &record)?;

        let key_id = source_key_id(id);
        // The key goes first: if the commit below fails, the source is already unreadable and
        // a retry finds the node still sealed and writes the tombstone.
        if let Some(vault) = &self.vault {
            vault.shred_at(ctx.tenant(), &key_id, now).await?;
        }
        if matches!(record.value.content, SourceContent::Shredded { .. }) {
            return Ok(Erasure {
                source: id,
                already_erased: true,
                retracted_claims: Vec::new(),
                commit: None,
            });
        }

        let mut changes = ChangeSet::new();
        let mut tombstone = record;
        tombstone.value.content = SourceContent::Shredded { at: now };
        changes.put_record(&tombstone)?;

        let mut retracted = Vec::new();
        let mut seen = BTreeSet::new();
        for edge in self
            .store
            .edges_to(ctx, &at, id.into(), Some(DERIVED_FROM))
            .await?
        {
            if !seen.insert(edge.from) {
                continue;
            }
            let Some(claim_node) = self.store.get_node(ctx, &at, edge.from).await? else {
                continue;
            };
            if claim_node.ty.as_str() != Claim::TYPE {
                continue;
            }
            let mut claim = Record::<Claim>::from_node(&claim_node)?;
            if claim.value.status == ClaimStatus::Retracted {
                continue;
            }
            if self.has_living_source(ctx, &at, edge.from, id).await? {
                continue;
            }
            claim.value.status = ClaimStatus::Retracted;
            retracted.push(claim.value.id);
            changes.put_record(&claim)?;
        }

        let meta = CommitMeta {
            actor: ctx.actor().clone(),
            cause: match ctx.actor() {
                Actor::Person(_) => Cause::Human,
                _ => Cause::System {
                    job: "erase_source".to_owned(),
                },
            },
            message: format!(
                "erase source {id}; retracted {} claim(s) left without a source",
                retracted.len()
            ),
            derived_from: Vec::new(),
            at: now,
        };
        let commit = self
            .store
            .commit(ctx, &main, Some(&head), changes, meta)
            .await?;
        Ok(Erasure {
            source: id,
            already_erased: false,
            retracted_claims: retracted,
            commit: Some(commit.id),
        })
    }

    /// Erases every source authored by `person` (same rule as [`Graph::erase_source`], checked
    /// for all of them before anything is erased) and returns the totals. The Person node
    /// stays: the directory entry is not knowledge. Idempotent.
    pub async fn erase_person(
        &self,
        ctx: &TenantCtx,
        person: PersonId,
        now: DateTime<Utc>,
    ) -> Result<PersonErasure, GraphError> {
        let at = Ref::Commit(self.store.resolve(ctx, &Ref::main()).await?);
        let principal = self.principal(ctx, &at).await?;
        let mut ids = Vec::new();
        for node in self
            .store
            .nodes_by_type(ctx, &at, &TypeName::new(Source::TYPE))
            .await?
        {
            let record = Record::<Source>::from_node(&node)?;
            if record.value.author == Some(person) {
                self.authorize_erase(ctx, &principal, &record)?;
                ids.push(record.value.id);
            }
        }
        let mut total = PersonErasure::default();
        for id in ids {
            let e = self.erase_source(ctx, id, now).await?;
            if e.already_erased {
                total.already_erased += 1;
            } else {
                total.sources_erased.push(id);
            }
            total.retracted_claims.extend(e.retracted_claims);
            total.commits.extend(e.commit);
        }
        Ok(total)
    }

    fn authorize_erase(
        &self,
        ctx: &TenantCtx,
        principal: &ko_policy::Principal,
        source: &Record<Source>,
    ) -> Result<(), GraphError> {
        if let (Actor::Person(p), Some(author)) = (ctx.actor(), source.value.author)
            && *p == author
        {
            return Ok(());
        }
        // Erasure is an administrative act, not a read: scopes do not apply, labels do.
        let resource = Resource::of_type(Source::TYPE).with_labels(source.labels.clone());
        self.authorizer
            .authorize(principal, Action::Erase, &resource, ())?;
        Ok(())
    }

    /// Whether `claim` derives from a source other than `erased` whose content is still
    /// readable. Missing sources do not count.
    async fn has_living_source(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        claim: NodeId,
        erased: SourceId,
    ) -> Result<bool, GraphError> {
        for edge in self
            .store
            .edges_from(ctx, at, claim, Some(DERIVED_FROM))
            .await?
        {
            if edge.to == NodeId::from(erased) {
                continue;
            }
            let Some(node) = self.store.get_node(ctx, at, edge.to).await? else {
                continue;
            };
            if node.ty.as_str() != Source::TYPE {
                continue;
            }
            let record = Record::<Source>::from_node(&node)?;
            let alive = match &record.value.content {
                SourceContent::Inline { .. } => true,
                SourceContent::Shredded { .. } => false,
                SourceContent::Sealed { .. } => match &self.vault {
                    Some(v) => {
                        v.has_key(ctx.tenant(), &source_key_id(record.value.id))
                            .await?
                    }
                    None => true,
                },
            };
            if alive {
                return Ok(true);
            }
        }
        Ok(false)
    }
}
