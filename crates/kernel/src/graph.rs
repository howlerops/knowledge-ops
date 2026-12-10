//! Generic graph records and the typed-struct to node conversion.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::error::KernelError;
use crate::ids::{EdgeId, NodeId, ScopeId};
use crate::label::LabelSet;

/// Name of a node or edge type.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TypeName(String);

impl TypeName {
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TypeName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Node and edge properties, ordered by key for deterministic serialisation.
pub type Props = BTreeMap<String, serde_json::Value>;

/// Rebuilds every JSON object in `value` with its keys in sorted order, at every depth.
///
/// Arrays keep their order. This works whether or not `serde_json`'s `preserve_order`
/// feature is enabled: the rebuilt map is inserted in sorted order, so it serialises
/// sorted either way.
pub fn canonicalize(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            let mut entries: Vec<(String, serde_json::Value)> =
                std::mem::take(map).into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            for (_, v) in entries.iter_mut() {
                canonicalize(v);
            }
            *map = entries.into_iter().collect();
        }
        serde_json::Value::Array(items) => {
            for item in items.iter_mut() {
                canonicalize(item);
            }
        }
        _ => {}
    }
}

/// Serialises `value` to compact JSON with every object's keys sorted at every depth.
///
/// Use this (not `serde_json::to_string`) when hashing or comparing bytes: the output is
/// byte-identical for equal values, independent of the `preserve_order` feature.
pub fn canonical_json<T: Serialize>(value: &T) -> Result<String, KernelError> {
    let mut json = serde_json::to_value(value).map_err(|e| KernelError::Decode(e.to_string()))?;
    canonicalize(&mut json);
    serde_json::to_string(&json).map_err(|e| KernelError::Decode(e.to_string()))
}

/// Writes props with canonicalised values, so nested objects serialise with sorted keys.
fn serialize_props<S: serde::Serializer>(props: &Props, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_map(props.iter().map(|(k, v)| {
        let mut canonical = v.clone();
        canonicalize(&mut canonical);
        (k, canonical)
    }))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub id: NodeId,
    pub ty: TypeName,
    #[serde(serialize_with = "serialize_props")]
    pub props: Props,
    pub labels: LabelSet,
    pub scopes: BTreeSet<ScopeId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Edge {
    pub id: EdgeId,
    pub ty: TypeName,
    pub from: NodeId,
    pub to: NodeId,
    #[serde(serialize_with = "serialize_props")]
    pub props: Props,
}

impl Edge {
    /// A new edge with a fresh id and empty props.
    pub fn new(ty: &str, from: NodeId, to: NodeId) -> Self {
        Self {
            id: EdgeId::new(),
            ty: TypeName::new(ty),
            from,
            to,
            props: Props::new(),
        }
    }
}

/// A kernel struct that is stored as a node.
pub trait KernelType: Serialize + DeserializeOwned {
    const TYPE: &'static str;
    fn node_id(&self) -> NodeId;
}

/// A typed value plus the access metadata every node carries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record<T> {
    pub value: T,
    pub labels: LabelSet,
    pub scopes: BTreeSet<ScopeId>,
}

impl<T: KernelType> Record<T> {
    /// No labels, no scopes.
    pub fn new(value: T) -> Self {
        Self {
            value,
            labels: LabelSet::empty(),
            scopes: BTreeSet::new(),
        }
    }

    pub fn with_labels(mut self, labels: LabelSet) -> Self {
        self.labels = labels;
        self
    }

    pub fn with_scope(mut self, scope: ScopeId) -> Self {
        self.scopes.insert(scope);
        self
    }

    pub fn to_node(&self) -> Result<Node, KernelError> {
        let json =
            serde_json::to_value(&self.value).map_err(|e| KernelError::Decode(e.to_string()))?;
        let serde_json::Value::Object(map) = json else {
            return Err(KernelError::Decode(format!(
                "{} did not serialise to an object",
                T::TYPE
            )));
        };
        let mut props: Props = map.into_iter().filter(|(k, _)| k != "id").collect();
        for value in props.values_mut() {
            canonicalize(value);
        }
        Ok(Node {
            id: self.value.node_id(),
            ty: TypeName::new(T::TYPE),
            props,
            labels: self.labels.clone(),
            scopes: self.scopes.clone(),
        })
    }

    pub fn from_node(node: &Node) -> Result<Self, KernelError> {
        if node.ty.as_str() != T::TYPE {
            return Err(KernelError::TypeMismatch {
                expected: T::TYPE.to_owned(),
                found: node.ty.as_str().to_owned(),
            });
        }
        let mut map: serde_json::Map<String, serde_json::Value> =
            node.props.clone().into_iter().collect();
        let id = serde_json::to_value(node.id).map_err(|e| KernelError::Decode(e.to_string()))?;
        map.insert("id".to_owned(), id);
        let value = serde_json::from_value(serde_json::Value::Object(map))
            .map_err(|e| KernelError::Decode(e.to_string()))?;
        Ok(Self {
            value,
            labels: node.labels.clone(),
            scopes: node.scopes.clone(),
        })
    }
}
