//! Governed writes.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ko_kernel::{
    ABOUT, ASSERTED_BY, Actor, BranchName, Cause, Claim, ClaimId, ClaimObject, CommitId,
    CommitMeta, DERIVED_FROM, Edge, EdgeId, IN_SCOPE, KernelType, Label, LabelSet, Node, NodeId,
    PersonId, Record, Scope, ScopeId, ScopeKind, Source, SourceContent, SourceId, TenantCtx,
};
use ko_policy::{Action, Principal, propagate_labels};
use ko_store::{ChangeSet, Commit, Ref, StoreError};

use crate::cache::{ScopeTable, derive_table};
use crate::error::GraphError;
use crate::graph::{Graph, LABEL_CONFIDENTIAL};
use crate::sources::source_key_id;

fn claim_object_node(claim: &Claim) -> Option<NodeId> {
    match &claim.object {
        ClaimObject::Node(n) => Some(*n),
        ClaimObject::Value(_) => None,
    }
}

/// The claim record with the labels and scopes it inherits from its sources.
fn claim_record(
    claim: Claim,
    sources: &[&SourceInfo],
    scopes: &[ScopeId],
    known: &ScopeTable,
) -> Result<Record<Claim>, GraphError> {
    let mut src_scopes = BTreeSet::new();
    for (_, sc) in sources {
        src_scopes.extend(sc.iter().copied());
    }
    let mut labels = propagate_labels(sources.iter().map(|(l, _)| l));
    if claim.confidential {
        labels.insert(Label::new(LABEL_CONFIDENTIAL)?);
    }
    let claim_scopes: BTreeSet<ScopeId> = if scopes.is_empty() {
        src_scopes
    } else {
        scopes.iter().copied().collect()
    };
    if let Some(missing) = claim_scopes.iter().find(|s| !known.contains_key(s)) {
        return Err(GraphError::UnknownScope(*missing));
    }
    Ok(Record {
        value: claim,
        labels,
        scopes: claim_scopes,
    })
}

const ONTOLOGY_TYPES: &[&str] = &["OntologyType", "OntologyRelation"];

/// An edge whose endpoint can only be checked against the store at commit time.
struct Deferred {
    ty: &'static str,
    from: NodeId,
    to: NodeId,
    /// `Some` when the target must exist (error `UnknownPerson`); `None` when optional.
    required_person: Option<PersonId>,
}

/// Labels and scopes of a cited source.
type SourceInfo = (LabelSet, BTreeSet<ScopeId>);

/// A claim citing at least one source this transaction did not add. The labels and scopes of
/// those sources are read by id at commit (`assert_claim` is synchronous).
struct PendingClaim {
    claim: Claim,
    sources: Vec<SourceId>,
    /// What the transaction itself knew of its added sources when the claim was asserted.
    local: BTreeMap<SourceId, SourceInfo>,
    scopes: Vec<ScopeId>,
}

/// A governed write against the branch head read at creation.
pub struct Tx {
    graph: Graph,
    ctx: TenantCtx,
    branch: BranchName,
    head: CommitId,
    principal: Principal,
    scopes: ScopeTable,
    /// The table at `head` as read, never changed by this transaction (`scopes` is a copy once
    /// `ensure_scope` adds one): the commit's table is derived from it.
    base_scopes: ScopeTable,
    /// The tenant's cache epoch before `base_scopes` was read.
    epoch: u64,
    /// Sources added by this transaction. Others are read by id at commit.
    sources: BTreeMap<SourceId, SourceInfo>,
    /// Claims waiting for the labels and scopes of sources read at commit.
    pending_claims: BTreeMap<NodeId, PendingClaim>,
    changes: ChangeSet,
    put_ids: BTreeSet<NodeId>,
    ontology_put: bool,
    deleted: Vec<NodeId>,
    deferred: Vec<Deferred>,
    /// Set by `tx_on_behalf`: the actor recorded in the commit (authorization ran as system).
    on_behalf: Option<Actor>,
    /// Authorized Source nodes with inline content, sealed at commit when the graph has a
    /// vault. The plaintext never reaches the `ChangeSet`.
    pending_seal: BTreeMap<NodeId, Node>,
    /// Sources written as `Shredded`: their keys are destroyed at commit.
    pending_shred: Vec<SourceId>,
    /// Sources `resolve_pending_claims` read at the head and found not erased (spec 0187): the
    /// erased-source check does not read them again.
    live_checked: BTreeSet<NodeId>,
    /// Author of each Source this transaction writes (not a tombstone): the person-erased
    /// marker is checked for each at commit (spec 0189).
    source_authors: BTreeMap<NodeId, PersonId>,
}

impl Tx {
    pub(crate) async fn start(
        graph: Graph,
        ctx: TenantCtx,
        branch: BranchName,
    ) -> Result<Self, GraphError> {
        let head = graph
            .store
            .resolve(&ctx, &Ref::Branch(branch.clone()))
            .await?;
        Self::start_at(graph, ctx, branch, head, None).await
    }

    pub(crate) async fn start_at(
        graph: Graph,
        ctx: TenantCtx,
        branch: BranchName,
        head: CommitId,
        on_behalf: Option<Actor>,
    ) -> Result<Self, GraphError> {
        let at = Ref::Commit(head.clone());
        let principal = graph.principal(&ctx, &at).await?;
        let epoch = graph.scope_cache.epoch(ctx.tenant());
        let scopes = graph.scopes_at(&ctx, &head).await?;
        Ok(Self {
            graph,
            ctx,
            branch,
            head,
            principal,
            base_scopes: scopes.clone(),
            scopes,
            epoch,
            sources: BTreeMap::new(),
            pending_claims: BTreeMap::new(),
            changes: ChangeSet::new(),
            put_ids: BTreeSet::new(),
            ontology_put: false,
            deleted: Vec::new(),
            deferred: Vec::new(),
            on_behalf,
            pending_seal: BTreeMap::new(),
            pending_shred: Vec::new(),
            live_checked: BTreeSet::new(),
            source_authors: BTreeMap::new(),
        })
    }

    /// Puts a kernel record. Requires `Action::Write` on it for the tx's principal.
    pub fn put<T: KernelType>(&mut self, record: Record<T>) -> Result<&mut Self, GraphError> {
        let node = record.to_node()?;
        self.put_node(node)
    }

    /// Puts a raw node (domain types). Same check.
    pub fn put_node(&mut self, node: Node) -> Result<&mut Self, GraphError> {
        let node = self
            .graph
            .authorizer
            .authorize_node(&self.principal, Action::Write, &*self.scopes, node)?
            .into_inner();
        if ONTOLOGY_TYPES.contains(&node.ty.as_str()) {
            self.ontology_put = true;
        }
        self.put_ids.insert(node.id);
        self.pending_seal.remove(&node.id);
        self.pending_claims.remove(&node.id);
        self.source_authors.remove(&node.id);
        if node.ty.as_str() == Source::TYPE
            && let Ok(rec) = Record::<Source>::from_node(&node)
            && let Some(author) = rec.value.author
            && !matches!(rec.value.content, SourceContent::Shredded { .. })
        {
            self.source_authors.insert(node.id, author);
        }
        if self.graph.vault.is_some() && node.ty.as_str() == Source::TYPE {
            match Record::<Source>::from_node(&node)?.value.content {
                SourceContent::Inline { .. } => {
                    self.pending_seal.insert(node.id, node);
                    return Ok(self);
                }
                SourceContent::Shredded { .. } => self.pending_shred.push(node.id.into()),
                SourceContent::Sealed { .. } => {}
            }
        }
        self.changes.put_node(node);
        Ok(self)
    }

    pub fn link(&mut self, edge_ty: &str, from: NodeId, to: NodeId) -> &mut Self {
        self.changes.put_edge(Edge::new(edge_ty, from, to));
        self
    }

    pub fn unlink(&mut self, edge: EdgeId) -> &mut Self {
        self.changes.delete_edge(edge);
        self
    }

    /// Deletion is authorized (`Write` on the stored node) at commit time.
    pub fn delete_node(&mut self, id: NodeId) -> &mut Self {
        self.pending_seal.remove(&id);
        self.pending_claims.remove(&id);
        self.source_authors.remove(&id);
        self.deleted.push(id);
        self.changes.delete_node(id);
        self
    }

    /// Creates a scope of this kind if the branch does not have one yet; returns its id.
    pub fn ensure_scope(&mut self, kind: ScopeKind, name: &str) -> Result<ScopeId, GraphError> {
        if let Some((id, _)) = self.scopes.iter().find(|(_, k)| **k == kind) {
            return Ok(*id);
        }
        let scope = Scope {
            id: ScopeId::new(),
            kind: kind.clone(),
            name: name.to_owned(),
        };
        let id = scope.id;
        self.put(Record::new(scope))?;
        Arc::make_mut(&mut self.scopes).insert(id, kind);
        Ok(id)
    }

    /// Stores a Source. Labels and scopes come from the record.
    pub fn add_source(&mut self, source: Record<Source>) -> Result<SourceId, GraphError> {
        let id = source.value.id;
        let (labels, scopes) = (source.labels.clone(), source.scopes.clone());
        self.put(source)?;
        self.sources.insert(id, (labels, scopes));
        Ok(id)
    }

    /// Stores a Claim derived from `sources`.
    ///
    /// Edges to the subject, object node and asserting person are resolved at commit time,
    /// since existence can only be checked against the store there.
    pub fn assert_claim(
        &mut self,
        claim: Claim,
        sources: &[SourceId],
        asserted_by: Option<PersonId>,
        scopes: &[ScopeId],
    ) -> Result<ClaimId, GraphError> {
        let id = claim.id;
        let node_id: NodeId = id.into();
        if sources.iter().any(|s| !self.sources.contains_key(s)) {
            // A cited source this transaction did not add: its labels and scopes are read by
            // id at commit. Explicit scopes can be checked now.
            if let Some(missing) = scopes.iter().find(|s| !self.scopes.contains_key(s)) {
                return Err(GraphError::UnknownScope(*missing));
            }
            let local = sources
                .iter()
                .filter_map(|s| self.sources.get(s).map(|i| (*s, i.clone())))
                .collect();
            let subject = claim.subject;
            let object_node = match &claim.object {
                ClaimObject::Node(n) => Some(*n),
                ClaimObject::Value(_) => None,
            };
            self.put_ids.insert(node_id);
            self.pending_claims.insert(
                node_id,
                PendingClaim {
                    claim,
                    sources: sources.to_vec(),
                    local,
                    scopes: scopes.to_vec(),
                },
            );
            for s in sources {
                self.link(DERIVED_FROM, node_id, (*s).into());
            }
            self.defer_claim_edges(node_id, subject, object_node, asserted_by);
            return Ok(id);
        }
        let infos: Vec<&SourceInfo> = sources.iter().filter_map(|s| self.sources.get(s)).collect();
        let record = claim_record(claim, &infos, scopes, &self.scopes)?;
        let (subject, object_node) = (record.value.subject, claim_object_node(&record.value));
        let claim_scopes = record.scopes.clone();
        self.put(record)?;
        for s in sources {
            self.link(DERIVED_FROM, node_id, (*s).into());
        }
        for sc in &claim_scopes {
            self.link(IN_SCOPE, node_id, (*sc).into());
        }
        self.defer_claim_edges(node_id, subject, object_node, asserted_by);
        Ok(id)
    }

    fn defer_claim_edges(
        &mut self,
        node_id: NodeId,
        subject: NodeId,
        object_node: Option<NodeId>,
        asserted_by: Option<PersonId>,
    ) {
        if let Some(p) = asserted_by {
            self.deferred.push(Deferred {
                ty: ASSERTED_BY,
                from: node_id,
                to: p.into(),
                required_person: Some(p),
            });
        }
        for target in std::iter::once(subject).chain(object_node) {
            self.deferred.push(Deferred {
                ty: ABOUT,
                from: node_id,
                to: target,
                required_person: None,
            });
        }
    }

    /// Reads each source cited by a pending claim once, by id, at the head, then writes the
    /// claims with the labels and scopes they would have had at `assert_claim` time.
    async fn resolve_pending_claims(&mut self) -> Result<(), GraphError> {
        let head_ref = Ref::Commit(self.head.clone());
        let mut fetched: BTreeMap<SourceId, SourceInfo> = BTreeMap::new();
        for (node_id, p) in std::mem::take(&mut self.pending_claims) {
            let mut infos: Vec<SourceInfo> = Vec::with_capacity(p.sources.len());
            for s in &p.sources {
                if let Some(i) = p.local.get(s).or_else(|| fetched.get(s)) {
                    infos.push(i.clone());
                    continue;
                }
                let node = self
                    .graph
                    .store
                    .get_node(&self.ctx, &head_ref, (*s).into())
                    .await?
                    .filter(|n| n.ty.as_str() == Source::TYPE)
                    .ok_or(GraphError::UnknownSource(*s))?;
                // Read for its labels and scopes anyway: whether it is erased costs no read.
                if self.graph.node_is_erased_source(&self.ctx, &node).await? {
                    return Err(GraphError::Vault(ko_vault::VaultError::Shredded));
                }
                self.live_checked.insert(node.id);
                let info = (node.labels, node.scopes);
                fetched.insert(*s, info.clone());
                infos.push(info);
            }
            let refs: Vec<&SourceInfo> = infos.iter().collect();
            let record = claim_record(p.claim, &refs, &p.scopes, &self.scopes)?;
            let claim_scopes = record.scopes.clone();
            self.put(record)?;
            for sc in &claim_scopes {
                self.link(IN_SCOPE, node_id, (*sc).into());
            }
        }
        Ok(())
    }
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty() && self.pending_seal.is_empty() && self.pending_claims.is_empty()
    }

    /// Commits with optimistic concurrency against the head read at `tx()` time.
    pub async fn commit(
        self,
        cause: Cause,
        message: &str,
        derived_from: Vec<SourceId>,
    ) -> Result<Commit, GraphError> {
        self.commit_at(cause, message, derived_from, Utc::now())
            .await
    }

    /// Like [`Tx::commit`] with an explicit timestamp, for deterministic tests.
    pub async fn commit_at(
        mut self,
        cause: Cause,
        message: &str,
        derived_from: Vec<SourceId>,
        at: DateTime<Utc>,
    ) -> Result<Commit, GraphError> {
        if self.is_empty() {
            return Err(StoreError::EmptyCommit.into());
        }
        self.resolve_pending_claims().await?;
        self.refuse_erased_sources(&derived_from).await?;
        self.refuse_erased_authors().await?;
        let head_ref = Ref::Commit(self.head.clone());
        let is_main = self.branch.is_main();
        let actor = self.on_behalf.as_ref().unwrap_or(self.ctx.actor()).clone();
        if is_main && matches!(actor, Actor::Agent { .. } | Actor::Skill(_)) {
            return Err(GraphError::BranchRequired(
                "agents and skills must write to a branch and have it merged".to_owned(),
            ));
        }
        let mut ontology = self.ontology_put;
        // Deletions: authorize Write on the stored node and note ontology deletions.
        for id in std::mem::take(&mut self.deleted) {
            let Some(node) = self.graph.store.get_node(&self.ctx, &head_ref, id).await? else {
                continue;
            };
            if ONTOLOGY_TYPES.contains(&node.ty.as_str()) {
                ontology = true;
            }
            self.graph.authorizer.authorize_node(
                &self.principal,
                Action::Write,
                &*self.scopes,
                node,
            )?;
        }
        let privileged = match &self.on_behalf {
            Some(a) => matches!(a, Actor::System | Actor::Connector { .. }),
            None => self.principal.system,
        };
        if is_main && ontology && !privileged {
            return Err(GraphError::BranchRequired(
                "ontology changes must be made on a branch".to_owned(),
            ));
        }
        for d in std::mem::take(&mut self.deferred) {
            let exists = self.put_ids.contains(&d.to)
                || self
                    .graph
                    .store
                    .get_node(&self.ctx, &head_ref, d.to)
                    .await?
                    .is_some();
            if exists {
                self.changes.put_edge(Edge::new(d.ty, d.from, d.to));
            } else if let Some(p) = d.required_person {
                return Err(GraphError::UnknownPerson(p));
            }
        }
        self.seal_pending(at).await?;
        let meta = CommitMeta {
            actor,
            cause,
            message: message.to_owned(),
            derived_from,
            at,
        };
        let derived = derive_table(&self.base_scopes, &self.changes);
        let commit = self
            .graph
            .store
            .commit(
                &self.ctx,
                &self.branch,
                Some(&self.head),
                self.changes,
                meta,
            )
            .await?;
        self.graph
            .note_commit(&self.ctx, self.epoch, &self.head, &commit, derived);
        if is_main {
            self.graph.text_committed(&self.ctx, &commit).await;
        }
        Ok(commit)
    }

    /// Refuses the commit when it derives knowledge from an erased source (spec 0187): a source
    /// named in the commit's `derived_from` or cited by a `derived_from` edge of the change set
    /// (`assert_claim`). A source this transaction writes itself is not checked (a connector
    /// deletion writes its source `Shredded` on purpose). The error is `Vault(Shredded)`, the
    /// one a seal under an erased source's id already gives; `GraphError::is_source_erased`
    /// names it. The check reads the sources
    /// at the head the commit is pinned to, in the same step that pins it: an erase that lands
    /// first moves the head (this commit is then read again at the new head), one that lands
    /// after finds this commit's claims and retracts them. The key of an erase that has shredded
    /// but not yet tombstoned counts as erased.
    async fn refuse_erased_sources(&self, derived_from: &[SourceId]) -> Result<(), GraphError> {
        let head_ref = Ref::Commit(self.head.clone());
        let mut cited: BTreeSet<NodeId> = BTreeSet::new();
        for change in &self.changes.changes {
            if let ko_store::Change::PutEdge(e) = change
                && e.ty.as_str() == DERIVED_FROM
                && !self.put_ids.contains(&e.to)
            {
                cited.insert(e.to);
            }
        }
        cited.extend(derived_from.iter().map(|s| NodeId::from(*s)));
        for id in cited {
            if self.put_ids.contains(&id) || self.live_checked.contains(&id) {
                continue;
            }
            if self
                .graph
                .source_erased_at(&self.ctx, &head_ref, id)
                .await?
            {
                return Err(GraphError::Vault(ko_vault::VaultError::Shredded));
            }
        }
        Ok(())
    }

    /// Refuses the commit when it adds a source authored by an erased person (spec 0189):
    /// `Graph::erase_person` writes the marker before it erases anything, and it is read here at
    /// the head the commit is pinned to, just before the store commit that pins it. A marker
    /// that lands first moves the head, so this commit loses the race and is checked again at
    /// the new head. On `main` that is the whole guarantee. A write on another branch is pinned
    /// to that branch's head, so the marker is read at the head of `main` (a marker written
    /// between this read and the commit is not seen); the merge into `main` is not checked.
    async fn refuse_erased_authors(&self) -> Result<(), GraphError> {
        let authors: BTreeSet<PersonId> = self.source_authors.values().copied().collect();
        if authors.is_empty() {
            return Ok(());
        }
        let at = if self.branch.is_main() {
            Ref::Commit(self.head.clone())
        } else {
            Ref::Commit(self.graph.store.resolve(&self.ctx, &Ref::main()).await?)
        };
        for person in authors {
            if self.graph.person_erased_at(&self.ctx, &at, person).await? {
                return Err(GraphError::person_erased(person));
            }
        }
        Ok(())
    }

    /// Seals inline sources under their own keys and destroys the keys of shredded ones. Runs
    /// after every check has passed and just before the store commit, so a rejected commit
    /// leaves no keys behind.
    async fn seal_pending(&mut self, at: DateTime<Utc>) -> Result<(), GraphError> {
        let Some(vault) = self.graph.vault.clone() else {
            return Ok(());
        };
        let tenant = self.ctx.tenant();
        for id in std::mem::take(&mut self.pending_shred) {
            vault.shred_at(tenant, &source_key_id(id), at).await?;
        }
        for (_, node) in std::mem::take(&mut self.pending_seal) {
            let mut record = Record::<Source>::from_node(&node)?;
            let SourceContent::Inline { text, language } = &record.value.content else {
                continue;
            };
            let sealed = vault
                .seal(tenant, &source_key_id(record.value.id), text.as_bytes())
                .await?;
            record.value.content = SourceContent::Sealed {
                sealed: (&sealed).into(),
                language: language.clone(),
            };
            self.changes.put_node(record.to_node()?);
        }
        Ok(())
    }
}
