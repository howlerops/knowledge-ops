use std::collections::BTreeMap;

use ko_kernel::{BranchName, KernelError, Node, NodeId, Props, TenantCtx, TypeName};
use ko_store::{ChangeSet, Ref, Store};
use serde::Serialize;
use serde::de::DeserializeOwned;
use uuid::Uuid;

use crate::error::OntologyError;
use crate::model::{ONTOLOGY_RELATION, ONTOLOGY_TYPE, Ontology, RelationDef, TypeDef};

/// Fixed namespace for ontology node ids.
const NAMESPACE: Uuid = Uuid::from_u128(0x6b6f_6f6e_746f_4c6f_6779_0000_0000_0001);

/// Deterministic node id of the type named `name`.
pub fn type_node_id(name: &str) -> NodeId {
    NodeId::from_uuid(Uuid::new_v5(&NAMESPACE, format!("type:{name}").as_bytes()))
}

/// Deterministic node id of the relation named `name`.
pub fn relation_node_id(name: &str) -> NodeId {
    NodeId::from_uuid(Uuid::new_v5(
        &NAMESPACE,
        format!("relation:{name}").as_bytes(),
    ))
}

fn to_props<T: Serialize>(def: &T) -> Result<Props, KernelError> {
    match serde_json::to_value(def).map_err(|e| KernelError::Decode(e.to_string()))? {
        serde_json::Value::Object(m) => Ok(m.into_iter().collect()),
        _ => Err(KernelError::Decode("def is not an object".to_owned())),
    }
}

fn from_props<T: DeserializeOwned>(node: &Node) -> Result<T, KernelError> {
    let map: serde_json::Map<_, _> = node.props.clone().into_iter().collect();
    serde_json::from_value(serde_json::Value::Object(map))
        .map_err(|e| KernelError::Decode(e.to_string()))
}

/// Reads the ontology stored at `at`.
pub async fn load(store: &dyn Store, ctx: &TenantCtx, at: &Ref) -> Result<Ontology, OntologyError> {
    Ok(load_nodes(store, ctx, at).await?.0)
}

type Existing = (BTreeMap<String, Node>, BTreeMap<String, Node>);

async fn load_nodes(
    store: &dyn Store,
    ctx: &TenantCtx,
    at: &Ref,
) -> Result<(Ontology, Existing), OntologyError> {
    let mut ontology = Ontology::empty();
    let mut type_nodes = BTreeMap::new();
    for node in store
        .nodes_by_type(ctx, at, &TypeName::new(ONTOLOGY_TYPE))
        .await?
    {
        let def: TypeDef = from_props(&node)?;
        type_nodes.insert(def.name.clone(), node);
        ontology.types.push(def);
    }
    let mut relation_nodes = BTreeMap::new();
    for node in store
        .nodes_by_type(ctx, at, &TypeName::new(ONTOLOGY_RELATION))
        .await?
    {
        let def: RelationDef = from_props(&node)?;
        relation_nodes.insert(def.name.clone(), node);
        ontology.relations.push(def);
    }
    Ok((ontology.sorted(), (type_nodes, relation_nodes)))
}

/// Changes that turn the ontology stored at the branch head into `target`
/// (puts for added/changed defs, deletes for removed ones). Node ids are stable per name.
pub async fn changes_to(
    store: &dyn Store,
    ctx: &TenantCtx,
    branch: &BranchName,
    target: &Ontology,
) -> Result<ChangeSet, OntologyError> {
    let at = Ref::Branch(branch.clone());
    let (current, (type_nodes, relation_nodes)) = load_nodes(store, ctx, &at).await?;
    let mut cs = ChangeSet::new();

    for t in &target.types {
        if current.type_def(&t.name) == Some(t) {
            continue;
        }
        let props = to_props(t)?;
        cs.put_node(put_node(
            type_nodes.get(&t.name),
            type_node_id(&t.name),
            ONTOLOGY_TYPE,
            props,
        ));
    }
    for (name, node) in &type_nodes {
        if target.type_def(name).is_none() {
            cs.delete_node(node.id);
        }
    }
    for r in &target.relations {
        if current.relations.iter().any(|c| c == r) {
            continue;
        }
        let props = to_props(r)?;
        cs.put_node(put_node(
            relation_nodes.get(&r.name),
            relation_node_id(&r.name),
            ONTOLOGY_RELATION,
            props,
        ));
    }
    for (name, node) in &relation_nodes {
        if !target.relations.iter().any(|r| &r.name == name) {
            cs.delete_node(node.id);
        }
    }
    Ok(cs)
}

fn put_node(existing: Option<&Node>, id: NodeId, ty: &str, props: Props) -> Node {
    match existing {
        Some(n) => Node { props, ..n.clone() },
        None => Node {
            id,
            ty: TypeName::new(ty),
            props,
            labels: ko_kernel::LabelSet::empty(),
            scopes: Default::default(),
        },
    }
}
