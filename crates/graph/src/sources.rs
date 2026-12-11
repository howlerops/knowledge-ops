//! Sealed sources: opening them for readers and erasing them.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use ko_kernel::{
    ABOUT, Actor, BranchName, Cause, Claim, ClaimId, ClaimObject, ClaimStatus, CommitId,
    CommitMeta, DERIVED_FROM, EdgeId, KERNEL_TYPES, KernelType, Node, NodeId, Pack, PackTarget,
    PersonId, Record, Source, SourceContent, SourceId, TenantCtx, TypeName,
};
use ko_policy::{Action, Resource};
use ko_store::{ChangeSet, Diff, ItemValue, Ref, StoreError};
use ko_vault::Sealed;

use crate::erase_repin::{self, ReadSet};
use crate::error::GraphError;
use crate::graph::Graph;
use crate::mark::{ErasureMark, ErasureOrigin};

/// The vault key id under which a source's content is sealed.
pub fn source_key_id(id: SourceId) -> String {
    format!("source:{id}")
}

/// The statement of a claim whose last living source was erased.
pub const ERASED_STATEMENT: &str = "[erased]";
/// Prop set on a claim node when it was erased (RFC 3339 time).
pub const ERASED_AT: &str = "erased_at";

/// Whether this claim node is in its erased form.
pub(crate) fn is_erased_claim(node: &Node) -> bool {
    node.ty.as_str() == Claim::TYPE
        && (node.props.contains_key(ERASED_AT)
            || node.props.get("statement").and_then(|v| v.as_str()) == Some(ERASED_STATEMENT))
}

/// Rewrites a claim node into its erased form: fixed statement, no object value, `erased_at`.
fn redact_claim_node(node: &mut Node, erased_at: Option<serde_json::Value>) {
    node.props.insert(
        "statement".to_owned(),
        serde_json::Value::String(ERASED_STATEMENT.to_owned()),
    );
    node.props.insert(
        "object".to_owned(),
        serde_json::json!({ "value": serde_json::Value::Null }),
    );
    if let Some(at) = erased_at {
        node.props.insert(ERASED_AT.to_owned(), at);
    }
}

/// The message of the commit that erases `source` (the graph's ledger entry for it).
pub(crate) fn erase_message_prefix(source: SourceId) -> String {
    format!("erase source {source};")
}

/// The source an erasure commit message names, if `message` is one (the message
/// `Graph::erase_source` writes). Lets a caller tell an erasure commit from any other.
pub fn erased_source_of(message: &str) -> Option<SourceId> {
    message
        .strip_prefix("erase source ")?
        .split(';')
        .next()?
        .parse()
        .ok()
}

/// Most commits one erase tries before it gives up with the head-moved error (spec 0182). Each
/// try after a commit that touched nothing the erase read is one log read and one commit; one
/// after a commit that did is a fresh read. By then the key is long gone and a repeated call
/// completes the erase.
pub const ERASE_MAX_COMMITS: usize = 256;

/// Most times `erase_person` lists the person's sources again after erasing the ones it found
/// (spec 0187). Each round erases what the previous round's head showed; a round that finds
/// nothing ends the erase. Past the bound the call fails with the head-moved error: what was
/// erased stays erased and a repeated call carries on.
pub const ERASE_PERSON_ROUNDS: usize = 16;

/// What the first read of an erase decided.
enum Planned {
    /// The source node is already the tombstone: nothing to write.
    Already,
    Commit(Box<ErasePlan>),
}

/// One erase, ready to commit at some head, with everything it read at the head it was built.
struct ErasePlan {
    changes: ChangeSet,
    meta: CommitMeta,
    retracted: Vec<ClaimId>,
    reads: ReadSet,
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
    /// The sources counted in `already_erased`.
    pub already_erased_sources: Vec<SourceId>,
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

    /// Whether the source `id` is erased at `at`: its node is the tombstone (`Shredded`), or it
    /// is sealed and its key is gone (the key is shredded before the tombstone commits). A
    /// missing node or a node that is not a Source is not erased. No authorization: callers
    /// above the crate use [`Graph::erased_sources`] (system ctx); this is the check `Tx` runs
    /// at the head it commits on (spec 0187).
    pub(crate) async fn source_erased_at(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        id: NodeId,
    ) -> Result<bool, GraphError> {
        let Some(node) = self.store.get_node(ctx, at, id).await? else {
            return Ok(false);
        };
        self.node_is_erased_source(ctx, &node).await
    }

    /// [`Graph::source_erased_at`] for a node already read: no store read, only the vault's
    /// live answer for a sealed source.
    pub(crate) async fn node_is_erased_source(
        &self,
        ctx: &TenantCtx,
        node: &Node,
    ) -> Result<bool, GraphError> {
        if node.ty.as_str() != Source::TYPE {
            return Ok(false);
        }
        let record = Record::<Source>::from_node(node)?;
        Ok(match &record.value.content {
            SourceContent::Shredded { .. } => true,
            SourceContent::Inline { .. } => false,
            SourceContent::Sealed { .. } => match &self.vault {
                Some(v) => {
                    !v.has_key(ctx.tenant(), &source_key_id(record.value.id))
                        .await?
                }
                None => false,
            },
        })
    }

    /// Which of `ids` are erased at the head of `main` (see `source_erased_at`): the tombstone is
    /// written, or the key is shredded. System ctx. Order of `ids`, each once. For a job that is
    /// about to derive knowledge from sources and wants to drop the erased ones; the write itself
    /// is refused by `Tx::commit` at the head it commits on whatever this said.
    pub async fn erased_sources(
        &self,
        ctx: &TenantCtx,
        ids: &[SourceId],
    ) -> Result<Vec<SourceId>, GraphError> {
        let store = self.system_store(ctx)?;
        let head = store.resolve(ctx, &Ref::main()).await?;
        let at = Ref::Commit(head);
        let mut out = Vec::new();
        for id in ids {
            if !out.contains(id) && self.source_erased_at(ctx, &at, (*id).into()).await? {
                out.push(*id);
            }
        }
        Ok(out)
    }

    /// Which of `ids` are claims in their erased form at the head of `main` (system ctx), in the
    /// order of `ids`, each once. For a follow-up job (conflict detection) that was queued with
    /// claim ids before the erase landed. Missing claims are not listed.
    pub async fn erased_claims(
        &self,
        ctx: &TenantCtx,
        ids: &[ClaimId],
    ) -> Result<Vec<ClaimId>, GraphError> {
        let store = self.system_store(ctx)?;
        let head = store.resolve(ctx, &Ref::main()).await?;
        let at = Ref::Commit(head);
        let mut out = Vec::new();
        for id in ids {
            if out.contains(id) {
                continue;
            }
            if let Some(node) = store.get_node(ctx, &at, (*id).into()).await?
                && is_erased_claim(&node)
            {
                out.push(*id);
            }
        }
        Ok(out)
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
        self.erase_source_for(ctx, id, now, ErasureOrigin::Source)
            .await
    }

    /// [`Graph::erase_source`] on behalf of a larger erasure (a person's sources, a file, a
    /// connector deletion). The erasure commit carries an [`ErasureMark`] naming `origin`, which
    /// is what the purge looks for.
    pub async fn erase_source_for(
        &self,
        ctx: &TenantCtx,
        id: SourceId,
        now: DateTime<Utc>,
        origin: ErasureOrigin,
    ) -> Result<Erasure, GraphError> {
        let main = BranchName::main();
        let head = self.store.resolve(ctx, &Ref::Branch(main.clone())).await?;
        // The key goes first (inside the first read, after the authorization): if no commit
        // below lands, the source is already unreadable and a repeated call finds the node
        // still sealed and writes the tombstone.
        let mut planned = self.plan_erase(ctx, &head, id, now, origin, true).await?;
        let mut pinned = head;
        let mut attempts = 0usize;
        loop {
            let plan = match planned {
                Planned::Already => {
                    return Ok(Erasure {
                        source: id,
                        already_erased: true,
                        retracted_claims: Vec::new(),
                        commit: None,
                    });
                }
                Planned::Commit(plan) => plan,
            };
            attempts += 1;
            let (parent_table, epoch) = self.parent_table(ctx, &pinned);
            let derived = parent_table.and_then(|t| crate::cache::derive_table(&t, &plan.changes));
            match self
                .store
                .commit(
                    ctx,
                    &main,
                    Some(&pinned),
                    plan.changes.clone(),
                    plan.meta.clone(),
                )
                .await
            {
                Ok(commit) => {
                    self.note_commit(ctx, epoch, &pinned, &commit, derived);
                    self.text_committed(ctx, &commit).await;
                    return Ok(Erasure {
                        source: id,
                        already_erased: false,
                        retracted_claims: plan.retracted,
                        commit: Some(commit.id),
                    });
                }
                Err(e @ StoreError::HeadMoved { .. }) => {
                    // Out of attempts: the key is gone and nothing else is written. The error
                    // is the head-moved one (the API's 409 "retry"); repeating the call
                    // finishes the erase.
                    if attempts >= ERASE_MAX_COMMITS {
                        return Err(e.into());
                    }
                    let new_head = self.store.resolve(ctx, &Ref::Branch(main.clone())).await?;
                    let unrelated = erase_repin::unrelated_since(
                        self.store.as_ref(),
                        ctx,
                        &pinned,
                        &new_head,
                        id,
                        &plan.reads,
                    )
                    .await?;
                    pinned = new_head;
                    planned = if unrelated {
                        Planned::Commit(plan)
                    } else {
                        self.plan_erase(ctx, &pinned, id, now, origin, false)
                            .await?
                    };
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Reads at `head` and builds the erasure of `id`: authorizes, shreds the key when `shred`
    /// (the first read only), and lists what to write. Every id it reads goes into the plan's
    /// [`ReadSet`].
    async fn plan_erase(
        &self,
        ctx: &TenantCtx,
        head: &CommitId,
        id: SourceId,
        now: DateTime<Utc>,
        origin: ErasureOrigin,
        shred: bool,
    ) -> Result<Planned, GraphError> {
        let at = Ref::Commit(head.clone());
        let mut reads = ReadSet::default();
        let principal = self.principal_reading(ctx, &at, Some(&mut reads)).await?;
        reads.node(id.into());
        let node = self
            .store
            .get_node(ctx, &at, id.into())
            .await?
            .filter(|n| n.ty.as_str() == Source::TYPE)
            .ok_or(GraphError::UnknownSource(id))?;
        let record = Record::<Source>::from_node(&node)?;
        self.authorize_erase(ctx, &principal, &record)?;

        if shred && let Some(vault) = &self.vault {
            vault
                .shred_at(ctx.tenant(), &source_key_id(id), now)
                .await?;
        }
        if matches!(record.value.content, SourceContent::Shredded { .. }) {
            return Ok(Planned::Already);
        }

        let mut changes = ChangeSet::new();
        let mut tombstone = record;
        tombstone.value.content = SourceContent::Shredded { at: now };
        changes.put_record(&tombstone)?;

        let mut retracted = Vec::new();
        let mut erased_claims: BTreeSet<NodeId> = BTreeSet::new();
        let mut seen = BTreeSet::new();
        let erased_at = serde_json::Value::String(now.to_rfc3339());
        for edge in self
            .edges_in(ctx, &at, id.into(), Some(DERIVED_FROM), &mut reads)
            .await?
        {
            if !seen.insert(edge.from) {
                continue;
            }
            reads.node(edge.from);
            let Some(claim_node) = self.store.get_node(ctx, &at, edge.from).await? else {
                continue;
            };
            if claim_node.ty.as_str() != Claim::TYPE || is_erased_claim(&claim_node) {
                continue;
            }
            let mut claim = Record::<Claim>::from_node(&claim_node)?;
            if self
                .has_living_source(ctx, &at, edge.from, id, &mut reads)
                .await?
            {
                continue;
            }
            // A claim already retracted for another reason still holds a paraphrase of the
            // erased text: it is redacted too, but it is not reported as newly retracted.
            if claim.value.status != ClaimStatus::Retracted {
                claim.value.status = ClaimStatus::Retracted;
                retracted.push(claim.value.id);
            }
            claim.value.statement = ERASED_STATEMENT.to_owned();
            claim.value.object = ClaimObject::Value(serde_json::Value::Null);
            let mut claim_node = claim.to_node()?;
            claim_node
                .props
                .insert(ERASED_AT.to_owned(), erased_at.clone());
            erased_claims.insert(edge.from);
            changes.put_node(claim_node);
        }
        let orphans = self
            .orphaned_entities(ctx, &at, id, &erased_claims, &mut reads)
            .await?;
        let mut deleted_edges: BTreeSet<EdgeId> = BTreeSet::new();
        for (entity, edges) in &orphans {
            for e in edges {
                if deleted_edges.insert(*e) {
                    changes.delete_edge(*e);
                }
            }
            changes.delete_node(*entity);
        }
        // A pack about a deleted entity is a summary of what was erased and can no longer be
        // rebuilt: it goes with the entity.
        if !orphans.is_empty() {
            let gone: BTreeSet<NodeId> = orphans.iter().map(|(n, _)| *n).collect();
            // Listed by type: every pack read here is in the read set, and any change of a
            // `Pack` node (a new one included) is never unrelated to this erase.
            reads.list_type(Pack::TYPE);
            for node in self
                .store
                .nodes_by_type(ctx, &at, &TypeName::new(Pack::TYPE))
                .await?
            {
                reads.node(node.id);
                let pack = Record::<Pack>::from_node(&node)?;
                if matches!(pack.value.target, PackTarget::Node(n) if gone.contains(&n)) {
                    for edge in self
                        .edges_out(ctx, &at, node.id, None, &mut reads)
                        .await?
                        .into_iter()
                        .chain(self.edges_in(ctx, &at, node.id, None, &mut reads).await?)
                    {
                        if deleted_edges.insert(edge.id) {
                            changes.delete_edge(edge.id);
                        }
                    }
                    changes.delete_node(node.id);
                }
            }
        }

        changes.put_node(ErasureMark::source(origin, id).to_node()?);
        let meta = CommitMeta {
            actor: ctx.actor().clone(),
            cause: match ctx.actor() {
                Actor::Person(_) => Cause::Human,
                _ => Cause::System {
                    job: "erase_source".to_owned(),
                },
            },
            message: format!(
                "{} retracted {} claim(s) left without a source; deleted {} entity node(s)",
                erase_message_prefix(id),
                retracted.len(),
                orphans.len()
            ),
            derived_from: Vec::new(),
            at: now,
        };
        Ok(Planned::Commit(Box::new(ErasePlan {
            changes,
            meta,
            retracted,
            reads,
        })))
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
        let mut total = PersonErasure::default();
        // A source whose erase ran out of attempts has lost its key (so its text is gone) but
        // not yet written its tombstone. The others are still erased, then the error is
        // returned; a repeated call reports the ones that landed as `already_erased` and
        // completes the rest.
        let mut incomplete = None;
        // Sources of this call already dealt with (erased by it, or found erased on the first
        // round): a later round lists the person's sources again, at the head the previous
        // round just committed, and acts only on the ones it has not seen. A source the person
        // saved while the round ran is new in that listing (spec 0187).
        let mut handled: BTreeSet<SourceId> = BTreeSet::new();
        for round in 0.. {
            let at = Ref::Commit(self.store.resolve(ctx, &Ref::main()).await?);
            let principal = self.principal(ctx, &at).await?;
            let mut ids = Vec::new();
            for node in self
                .store
                .nodes_by_type(ctx, &at, &TypeName::new(Source::TYPE))
                .await?
            {
                let record = Record::<Source>::from_node(&node)?;
                if record.value.author == Some(person) && !handled.contains(&record.value.id) {
                    // Authorized for every source before anything of this round is erased.
                    self.authorize_erase(ctx, &principal, &record)?;
                    ids.push(record.value.id);
                }
            }
            if round == 0 {
                // After every source is authorized and before the first is erased: from this
                // commit on no commit can add a source of the person (spec 0189), so the
                // rounds below end. The commit is written even when there is nothing to erase.
                self.authorize_mark(ctx, &principal, person)?;
                // Not in `commits`: that lists the commits that erased sources.
                self.mark_person_erased(ctx, person, now).await?;
            }
            if ids.is_empty() && round == 0 {
                // Sources saved between the listing and the marker: one more look at the new head.
                continue;
            }
            if ids.is_empty() {
                break;
            }
            if round >= ERASE_PERSON_ROUNDS {
                // The person keeps saving faster than the erase lists. What was erased stays
                // erased; a repeated call carries on from the head.
                let actual = self.store.resolve(ctx, &Ref::main()).await?;
                let expected = match &at {
                    Ref::Commit(c) => c.to_string(),
                    _ => String::new(),
                };
                return Err(StoreError::HeadMoved {
                    expected,
                    actual: actual.to_string(),
                }
                .into());
            }
            for id in ids {
                handled.insert(id);
                let e = match self
                    .erase_source_for(ctx, id, now, ErasureOrigin::Person(person))
                    .await
                {
                    Ok(e) => e,
                    Err(e @ GraphError::Store(StoreError::HeadMoved { .. })) => {
                        incomplete.get_or_insert(e);
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                if e.already_erased {
                    total.already_erased += 1;
                    total.already_erased_sources.push(id);
                } else {
                    total.sources_erased.push(id);
                }
                total.retracted_claims.extend(e.retracted_claims);
                total.commits.extend(e.commit);
            }
        }
        match incomplete {
            Some(e) => Err(e),
            None => Ok(total),
        }
    }

    /// `Store::edges_from`, recorded in `reads`: the node is an anchor and both ends of every
    /// edge returned are read.
    pub(crate) async fn edges_out(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        node: NodeId,
        ty: Option<&str>,
        reads: &mut ReadSet,
    ) -> Result<Vec<ko_kernel::Edge>, GraphError> {
        reads.anchor(node);
        let edges = self.store.edges_from(ctx, at, node, ty).await?;
        edges.iter().for_each(|e| reads.edge(e));
        Ok(edges)
    }

    /// `Store::edges_to`, recorded like [`Graph::edges_out`].
    pub(crate) async fn edges_in(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        node: NodeId,
        ty: Option<&str>,
        reads: &mut ReadSet,
    ) -> Result<Vec<ko_kernel::Edge>, GraphError> {
        reads.anchor(node);
        let edges = self.store.edges_to(ctx, at, node, ty).await?;
        edges.iter().for_each(|e| reads.edge(e));
        Ok(edges)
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

    /// Whether the source node `id` still has readable content. `erasing` is the source being
    /// erased right now (its key is already shredded, but without a vault it is still inline).
    async fn source_alive(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        id: NodeId,
        erasing: SourceId,
        reads: &mut ReadSet,
    ) -> Result<bool, GraphError> {
        if id == NodeId::from(erasing) {
            return Ok(false);
        }
        reads.node(id);
        let Some(node) = self.store.get_node(ctx, at, id).await? else {
            return Ok(false);
        };
        if node.ty.as_str() != Source::TYPE {
            return Ok(false);
        }
        let record = Record::<Source>::from_node(&node)?;
        Ok(match &record.value.content {
            SourceContent::Inline { .. } => true,
            SourceContent::Shredded { .. } => false,
            SourceContent::Sealed { .. } => match &self.vault {
                Some(v) => {
                    v.has_key(ctx.tenant(), &source_key_id(record.value.id))
                        .await?
                }
                None => true,
            },
        })
    }

    /// Whether `claim` derives from a source other than `erased` whose content is still
    /// readable. Missing sources do not count.
    async fn has_living_source(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        claim: NodeId,
        erased: SourceId,
        reads: &mut ReadSet,
    ) -> Result<bool, GraphError> {
        for edge in self
            .edges_out(ctx, at, claim, Some(DERIVED_FROM), reads)
            .await?
        {
            if self.source_alive(ctx, at, edge.to, erased, reads).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Domain entities (not kernel types) that were created by commits derived only from
    /// erased sources and are now left with no living claim and no other reference: each with
    /// the edges to delete along with it (its outgoing edges and the `about` edges of claims
    /// that no longer say anything). Ordered by node id.
    async fn orphaned_entities(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        erasing: SourceId,
        erased_claims: &BTreeSet<NodeId>,
        reads: &mut ReadSet,
    ) -> Result<Vec<(NodeId, Vec<EdgeId>)>, GraphError> {
        let log = self.store.log(ctx, at, usize::MAX).await?;
        // Candidates: everything written by commits derived from this source, and whatever
        // the claims drawn from it are about.
        let mut candidates = BTreeSet::new();
        for commit in &log {
            if commit.meta.derived_from.contains(&erasing) {
                candidates.extend(commit.changed_nodes.iter().copied());
            }
        }
        for edge in self
            .edges_in(ctx, at, erasing.into(), Some(DERIVED_FROM), reads)
            .await?
        {
            for about in self
                .edges_out(ctx, at, edge.from, Some(ABOUT), reads)
                .await?
            {
                candidates.insert(about.to);
            }
        }
        let mut out = Vec::new();
        for entity in candidates {
            reads.node(entity);
            let Some(node) = self.store.get_node(ctx, at, entity).await? else {
                continue;
            };
            if KERNEL_TYPES.contains(&node.ty.as_str()) {
                continue;
            }
            let mut edges = Vec::new();
            let mut referenced = false;
            for edge in self.edges_in(ctx, at, entity, None, reads).await? {
                let silent = edge.ty.as_str() == ABOUT
                    && self
                        .claim_is_silent(ctx, at, edge.from, erased_claims, reads)
                        .await?;
                if silent {
                    edges.push(edge.id);
                } else {
                    referenced = true;
                    break;
                }
            }
            if referenced {
                continue;
            }
            for edge in self.edges_out(ctx, at, entity, None, reads).await? {
                edges.push(edge.id);
            }
            // The oldest commit that wrote the node created it.
            let creator = log.iter().rfind(|c| c.changed_nodes.contains(&entity));
            let Some(creator) = creator else { continue };
            if creator.meta.derived_from.is_empty() {
                continue;
            }
            let mut all_gone = true;
            for source in &creator.meta.derived_from {
                if self
                    .source_alive(ctx, at, NodeId::from(*source), erasing, reads)
                    .await?
                {
                    all_gone = false;
                    break;
                }
            }
            if all_gone {
                out.push((entity, edges));
            }
        }
        Ok(out)
    }

    /// A claim that says nothing any more: erased by this commit or retracted (and therefore
    /// not living knowledge about its subject).
    async fn claim_is_silent(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        claim: NodeId,
        erased_claims: &BTreeSet<NodeId>,
        reads: &mut ReadSet,
    ) -> Result<bool, GraphError> {
        if erased_claims.contains(&claim) {
            return Ok(true);
        }
        reads.node(claim);
        let Some(node) = self.store.get_node(ctx, at, claim).await? else {
            return Ok(true);
        };
        if node.ty.as_str() != Claim::TYPE {
            return Ok(false);
        }
        Ok(Record::<Claim>::from_node(&node)?.value.status == ClaimStatus::Retracted)
    }

    /// Returns `node` in its erased form when it is a claim that is erased at the head of
    /// `main`, whatever commit `node` was read at. Other nodes pass through.
    pub(crate) async fn redact_erased(
        &self,
        ctx: &TenantCtx,
        mut node: Node,
    ) -> Result<Node, GraphError> {
        if node.ty.as_str() != Claim::TYPE {
            return Ok(node);
        }
        if is_erased_claim(&node) {
            redact_claim_node(&mut node, None);
            return Ok(node);
        }
        let head = self.store.resolve(ctx, &Ref::main()).await?;
        if let Some(now) = self
            .store
            .get_node(ctx, &Ref::Commit(head), node.id)
            .await?
            && is_erased_claim(&now)
        {
            redact_claim_node(&mut node, now.props.get(ERASED_AT).cloned());
        }
        Ok(node)
    }

    /// [`Graph::redact_erased`] for many nodes read at `at`, in order, with the same answer for
    /// each. A claim that is not erased in the version read is compared with its version at the
    /// head of `main`: one read of the head for all of them, and none when `at` is the head
    /// (the version read is then the head's).
    pub(crate) async fn redact_erased_many(
        &self,
        ctx: &TenantCtx,
        at: &CommitId,
        nodes: Vec<Node>,
    ) -> Result<Vec<Node>, GraphError> {
        let mut nodes = nodes;
        let mut check: Vec<usize> = Vec::new();
        for (i, node) in nodes.iter_mut().enumerate() {
            if node.ty.as_str() != Claim::TYPE {
                continue;
            }
            if is_erased_claim(node) {
                redact_claim_node(node, None);
            } else {
                check.push(i);
            }
        }
        if check.is_empty() {
            return Ok(nodes);
        }
        let head = self.store.resolve(ctx, &Ref::main()).await?;
        if &head == at {
            return Ok(nodes);
        }
        let ids: Vec<NodeId> = check.iter().map(|i| nodes[*i].id).collect();
        let now = self
            .store
            .get_nodes(ctx, &Ref::Commit(head), &ids)
            .await?;
        for (i, now) in check.into_iter().zip(now) {
            if let Some(now) = now
                && is_erased_claim(&now)
            {
                redact_claim_node(&mut nodes[i], now.props.get(ERASED_AT).cloned());
            }
        }
        Ok(nodes)
    }

    /// The ledger diff between two refs (system ctx), with every claim that is erased at head
    /// shown in its erased form on both sides: no statement or object value of an erased claim
    /// is returned.
    pub async fn diff(&self, ctx: &TenantCtx, from: &Ref, to: &Ref) -> Result<Diff, GraphError> {
        let store = self.system_store(ctx)?;
        let mut diff = store.diff(ctx, from, to).await?;
        for entry in &mut diff.entries {
            for side in [&mut entry.before, &mut entry.after] {
                if let Some(ItemValue::Node(n)) = side.take() {
                    *side = Some(ItemValue::Node(self.redact_erased(ctx, n).await?));
                }
            }
        }
        Ok(diff)
    }

    /// The commit on `main` that erased `source`, if there is one (system ctx).
    pub async fn erasure_commit(
        &self,
        ctx: &TenantCtx,
        source: SourceId,
    ) -> Result<Option<CommitId>, GraphError> {
        let store = self.system_store(ctx)?;
        let prefix = erase_message_prefix(source);
        Ok(store
            .log(ctx, &Ref::main(), usize::MAX)
            .await?
            .into_iter()
            .find(|c| c.meta.message.starts_with(&prefix))
            .map(|c| c.id))
    }
}
