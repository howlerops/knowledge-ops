//! The typed marker on an erasure commit (spec 0068).
//!
//! The purge used to find erasures by the text of a commit message ("erase source <id>;"), which
//! only `Graph::erase_source` writes. Every path that erases (a source, a person's sources, a
//! file, a connector deletion) now writes, in the erasure's own commit, one `ErasureMark` node:
//! the origin of the erasure, the sources it erased and the nodes it blanked. The purge reads
//! the marks, not messages. The old message is still recognised so existing data purges.
//!
//! A mark holds ids only. It carries the `internal` label, no scopes and no top-level string
//! prop, so it is never shown or embedded. Its id is a v5 of what it is about, so a repeated
//! erasure of the same subject rewrites it instead of adding another.

use std::collections::BTreeSet;

use ko_kernel::{Label, LabelSet, Node, NodeId, PersonId, Props, SourceId, TypeName};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::error::GraphError;

/// Node type of the marker.
pub const ERASURE_MARK_TYPE: &str = "ErasureMark";

const MARK_NAMESPACE: Uuid = Uuid::from_u128(0x6b6f_6572_6173_656d_6172_6b00_0000_0068);

/// What started an erasure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ErasureOrigin {
    /// One source, erased directly (`DELETE /v1/sources/{id}`).
    Source,
    /// Every source a person authored.
    Person(PersonId),
    /// A file: the item node, the sources of its text and of the perceptions about it.
    File(NodeId),
    /// An item deleted at the connector's source.
    Connector,
}

impl ErasureOrigin {
    /// A stable short name: `source`, `person`, `file` or `connector`.
    pub fn kind(&self) -> &'static str {
        match self {
            ErasureOrigin::Source => "source",
            ErasureOrigin::Person(_) => "person",
            ErasureOrigin::File(_) => "file",
            ErasureOrigin::Connector => "connector",
        }
    }

    /// The person or file item the erasure was for, if any.
    pub fn subject(&self) -> Option<NodeId> {
        match self {
            ErasureOrigin::Person(p) => Some((*p).into()),
            ErasureOrigin::File(n) => Some(*n),
            _ => None,
        }
    }

    fn code(&self) -> u64 {
        match self {
            ErasureOrigin::Source => 0,
            ErasureOrigin::Person(_) => 1,
            ErasureOrigin::File(_) => 2,
            ErasureOrigin::Connector => 3,
        }
    }
}

/// The marker of one erasure commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErasureMark {
    pub origin: ErasureOrigin,
    /// Sources this commit erased.
    pub sources: Vec<SourceId>,
    /// Nodes this commit rewrote to a blank form (a file's item and document). The purge gives
    /// every older stored version of each the props the commit gave it.
    pub blanked: Vec<NodeId>,
    /// Makes the id of a text erasure ([`ErasureMark::text`]) unique per erasure (milliseconds).
    /// Not stored: a mark read back has `None`.
    pub salt: Option<i64>,
}

impl ErasureMark {
    /// The mark of the commit that erases one source.
    pub fn source(origin: ErasureOrigin, source: SourceId) -> Self {
        Self {
            origin,
            sources: vec![source],
            blanked: Vec::new(),
            salt: None,
        }
    }

    /// The mark of a file's own erasure commit.
    pub fn file(item: NodeId, blanked: Vec<NodeId>) -> Self {
        Self {
            origin: ErasureOrigin::File(item),
            sources: Vec::new(),
            blanked,
            salt: None,
        }
    }

    /// The mark of a commit that blanks text a person wrote themselves (Slack conversation
    /// turns, chat turns, thread summaries, memories; spec 0069). No source is involved: the
    /// purge gives every older stored version of each blanked node the props this commit
    /// gave it. `at_ms` keeps the id of each such erasure distinct.
    pub fn text(person: PersonId, blanked: Vec<NodeId>, at_ms: i64) -> Self {
        Self {
            origin: ErasureOrigin::Person(person),
            sources: Vec::new(),
            blanked,
            salt: Some(at_ms),
        }
    }

    /// The marker's node id: deterministic, from the erasure's subject.
    pub fn id(&self) -> NodeId {
        let name = match (self.sources.first(), &self.origin) {
            (Some(s), _) => format!("source/{s}"),
            (None, ErasureOrigin::File(n)) => format!("file/{n}"),
            (None, o) => format!(
                "{}/{:?}/{:?}/{:?}",
                o.kind(),
                o.subject(),
                self.blanked,
                self.salt
            ),
        };
        NodeId::from_uuid(Uuid::new_v5(&MARK_NAMESPACE, name.as_bytes()))
    }

    /// The node to put in the erasure's commit.
    pub fn to_node(&self) -> Result<Node, GraphError> {
        let ids = |v: Vec<String>| Value::Array(v.into_iter().map(Value::String).collect());
        let mut props = Props::new();
        props.insert("kind".to_owned(), json!(self.origin.code()));
        props.insert(
            "subject".to_owned(),
            ids(self
                .origin
                .subject()
                .iter()
                .map(ToString::to_string)
                .collect()),
        );
        props.insert(
            "sources".to_owned(),
            ids(self.sources.iter().map(ToString::to_string).collect()),
        );
        props.insert(
            "blanked".to_owned(),
            ids(self.blanked.iter().map(ToString::to_string).collect()),
        );
        Ok(Node {
            id: self.id(),
            ty: TypeName::new(ERASURE_MARK_TYPE),
            props,
            labels: LabelSet::from_labels([Label::new("internal")?]),
            scopes: BTreeSet::new(),
        })
    }

    /// Reads a marker back; `None` for a node that is not one or is malformed.
    pub fn from_node(node: &Node) -> Option<Self> {
        if node.ty.as_str() != ERASURE_MARK_TYPE {
            return None;
        }
        fn parsed<T: std::str::FromStr>(props: &Props, key: &str) -> Vec<T> {
            match props.get(key) {
                Some(Value::Array(items)) => items
                    .iter()
                    .filter_map(|v| v.as_str()?.parse().ok())
                    .collect(),
                _ => Vec::new(),
            }
        }
        let subject: Option<NodeId> = parsed::<NodeId>(&node.props, "subject").first().copied();
        let origin = match node.props.get("kind")?.as_u64()? {
            0 => ErasureOrigin::Source,
            1 => ErasureOrigin::Person(PersonId::from(subject?)),
            2 => ErasureOrigin::File(subject?),
            3 => ErasureOrigin::Connector,
            _ => return None,
        };
        Some(Self {
            origin,
            sources: parsed(&node.props, "sources"),
            blanked: parsed(&node.props, "blanked"),
            salt: None,
        })
    }
}
