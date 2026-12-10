//! Public value types of the store contract.

use std::collections::BTreeMap;

use ko_kernel::{
    BranchName, CommitId, CommitMeta, Edge, EdgeId, KernelError, KernelType, Node, NodeId, Props,
    Record,
};
use serde::{Deserialize, Serialize};

/// A point in history: a branch head or a fixed commit.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Ref {
    Branch(BranchName),
    Commit(CommitId),
}

impl Ref {
    pub fn main() -> Self {
        Ref::Branch(BranchName::main())
    }
}

impl From<BranchName> for Ref {
    fn from(b: BranchName) -> Self {
        Ref::Branch(b)
    }
}

impl From<CommitId> for Ref {
    fn from(c: CommitId) -> Self {
        Ref::Commit(c)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Change {
    PutNode(Node),
    DeleteNode(NodeId),
    PutEdge(Edge),
    DeleteEdge(EdgeId),
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChangeSet {
    pub changes: Vec<Change>,
}

impl ChangeSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn put_node(&mut self, node: Node) -> &mut Self {
        self.changes.push(Change::PutNode(node));
        self
    }

    pub fn delete_node(&mut self, id: NodeId) -> &mut Self {
        self.changes.push(Change::DeleteNode(id));
        self
    }

    pub fn put_edge(&mut self, edge: Edge) -> &mut Self {
        self.changes.push(Change::PutEdge(edge));
        self
    }

    pub fn delete_edge(&mut self, id: EdgeId) -> &mut Self {
        self.changes.push(Change::DeleteEdge(id));
        self
    }

    /// Convenience: `record.to_node()` then `put_node`.
    pub fn put_record<T: KernelType>(
        &mut self,
        record: &Record<T>,
    ) -> Result<&mut Self, StoreError> {
        let node = record.to_node()?;
        Ok(self.put_node(node))
    }

    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Commit {
    pub id: CommitId,
    /// 0 for the root, 1 normal, 2 merge.
    pub parents: Vec<CommitId>,
    pub meta: CommitMeta,
    /// Sorted, deduplicated; includes deletions.
    pub changed_nodes: Vec<NodeId>,
    pub changed_edges: Vec<EdgeId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchInfo {
    pub name: BranchName,
    pub head: CommitId,
}

/// A node or edge id. Orders nodes before edges, then by id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Item {
    Node(NodeId),
    Edge(EdgeId),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ItemValue {
    Node(Node),
    Edge(Edge),
}

#[derive(Debug, Clone, PartialEq)]
pub struct DiffEntry {
    pub item: Item,
    pub before: Option<ItemValue>,
    pub after: Option<ItemValue>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Diff {
    /// Sorted by item id.
    pub entries: Vec<DiffEntry>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MergeConflict {
    pub item: Item,
    pub base: Option<ItemValue>,
    pub ours: Option<ItemValue>,
    pub theirs: Option<ItemValue>,
    /// Conflicting prop keys; empty for whole-item conflicts.
    pub fields: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Choice {
    /// The target's value.
    Ours,
    /// The source's value.
    Theirs,
    /// An explicit value; `None` deletes the item.
    Custom(Option<ItemValue>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct MergeResolution {
    pub item: Item,
    pub choice: Choice,
}

/// The variant layout is part of the contract, so the size difference is accepted.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum MergeOutcome {
    UpToDate,
    FastForward(CommitId),
    Merged(Commit),
    /// Nothing was written.
    Conflicts(Vec<MergeConflict>),
}

/// What a purge puts in place of the text stored for one node (see [`Purge`]).
#[derive(Debug, Clone, PartialEq)]
pub enum Replacement {
    /// These props are overwritten in every older stored version that has them (a prop the
    /// version does not have holds no text and is not added). Other props, labels, scopes,
    /// the type and all edges stay.
    Props(BTreeMap<String, serde_json::Value>),
    /// Every older version becomes a tombstone: the same id, type, labels and scopes, and no
    /// props. Edges stay (they need their endpoints).
    Remove,
}

/// One exact version of a node and what replaces it: every older stored version whose props
/// equal `old` gets props `new` (labels, scopes and type stay). Versions with other props are
/// never touched, so a purge can target only the versions that hold some text.
#[derive(Debug, Clone, PartialEq)]
pub struct VersionPurge {
    pub node: NodeId,
    pub old: Props,
    pub new: Props,
}

/// A request to rewrite stored history so that text is no longer in it (ADR 0014).
///
/// "Older" means every commit of the tenant's graph (on any branch) that is neither `before`
/// nor one of its descendants; a commit on a side branch is therefore rewritten even when it
/// was made after `before` in time, as long as it does not descend from it.
#[derive(Debug, Clone, PartialEq)]
pub struct Purge {
    pub before: CommitId,
    /// Whole-node replacements: every older version of each node.
    pub nodes: BTreeMap<NodeId, Replacement>,
    /// Exact-version replacements (see [`VersionPurge`]).
    pub versions: Vec<VersionPurge>,
}

impl Purge {
    pub fn new(before: CommitId) -> Self {
        Self {
            before,
            nodes: BTreeMap::new(),
            versions: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty() && self.versions.is_empty()
    }
}

/// One stored version of a node: the content a commit wrote, and that commit (spec 0190).
#[derive(Debug, Clone, PartialEq)]
pub struct NodeVersion {
    /// The commit that wrote this version.
    pub commit: CommitId,
    pub node: Node,
}

/// What a purge rewrote.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Purged {
    /// Node versions rewritten: a (commit, node) pair counts when the commit wrote that
    /// version and its stored value changed. A second identical purge reports 0.
    pub versions: usize,
    /// The commits that wrote a rewritten version, sorted. Their ids are unchanged but no
    /// longer name what is stored: they are listed by [`crate::Store::redacted_commits`].
    pub commits: Vec<CommitId>,
}

/// Why a store refuses to purge history although it implements the operation (spec 0082).
/// A fixed code: it never carries a path, a bucket name or any text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PurgeBlock {
    /// The storage server does not enforce the conditional writes the purge's atomic switch
    /// relies on, so running the purge would be an unguarded overwrite.
    StorageCannotPurgeSafely,
}

impl PurgeBlock {
    /// The code shown to admins.
    pub fn as_str(&self) -> &'static str {
        match self {
            PurgeBlock::StorageCannotPurgeSafely => "storage_cannot_purge_safely",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("graph not found for tenant")]
    GraphNotFound,
    #[error("graph already exists for tenant")]
    GraphExists,
    #[error("branch not found: {0}")]
    BranchNotFound(String),
    #[error("branch already exists: {0}")]
    BranchExists(String),
    #[error("commit not found: {0}")]
    CommitNotFound(String),
    #[error("head moved: expected {expected}, actual {actual}")]
    HeadMoved { expected: String, actual: String },
    #[error("edge {edge} references missing node {missing}")]
    DanglingEdge { edge: EdgeId, missing: NodeId },
    #[error("branch is protected: {0}")]
    ProtectedBranch(String),
    #[error("empty commit")]
    EmptyCommit,
    #[error("kernel error: {0}")]
    Kernel(#[from] KernelError),
    #[error("backend error: {0}")]
    Backend(String),
    /// The backend does not implement this optional operation (for example purging history).
    #[error("this store backend does not support the operation")]
    Unsupported,
}
