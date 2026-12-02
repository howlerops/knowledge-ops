//! Public value types of the store contract.

use ko_kernel::{
    BranchName, CommitId, CommitMeta, Edge, EdgeId, KernelError, KernelType, Node, NodeId, Record,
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
}
