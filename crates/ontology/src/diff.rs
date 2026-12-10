use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::model::{Ontology, PropDef, RelationDef, TypeDef, kind_str};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TypeChange {
    Added(TypeDef),
    Removed(TypeDef),
    /// A type whose def differs. All lists empty and `description_changed` false means only
    /// `serves_goals` or `half_life_days` changed.
    Changed {
        name: String,
        added_props: Vec<PropDef>,
        removed_props: Vec<PropDef>,
        changed_props: Vec<(PropDef, PropDef)>,
        description_changed: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RelationChange {
    Added(RelationDef),
    Removed(RelationDef),
    Changed(RelationDef, RelationDef),
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct OntologyDiff {
    pub types: Vec<TypeChange>,
    pub relations: Vec<RelationChange>,
}

fn prop_map(t: &TypeDef) -> BTreeMap<&str, &PropDef> {
    t.props.iter().map(|p| (p.name.as_str(), p)).collect()
}

fn type_change(old: &TypeDef, new: &TypeDef) -> Option<TypeChange> {
    if old == new {
        return None;
    }
    let (om, nm) = (prop_map(old), prop_map(new));
    let added_props = nm
        .iter()
        .filter(|(k, _)| !om.contains_key(*k))
        .map(|(_, p)| (*p).clone())
        .collect();
    let removed_props = om
        .iter()
        .filter(|(k, _)| !nm.contains_key(*k))
        .map(|(_, p)| (*p).clone())
        .collect();
    let changed_props = om
        .iter()
        .filter_map(|(k, o)| {
            nm.get(k)
                .filter(|n| *n != o)
                .map(|n| ((*o).clone(), (*n).clone()))
        })
        .collect();
    Some(TypeChange::Changed {
        name: new.name.clone(),
        added_props,
        removed_props,
        changed_props,
        description_changed: old.description != new.description,
    })
}

pub(crate) fn diff(old: &Ontology, new: &Ontology) -> OntologyDiff {
    let ot: BTreeMap<&str, &TypeDef> = old.types.iter().map(|t| (t.name.as_str(), t)).collect();
    let nt: BTreeMap<&str, &TypeDef> = new.types.iter().map(|t| (t.name.as_str(), t)).collect();
    let mut types = Vec::new();
    for name in ot
        .keys()
        .chain(nt.keys())
        .collect::<std::collections::BTreeSet<_>>()
    {
        match (ot.get(name), nt.get(name)) {
            (None, Some(n)) => types.push(TypeChange::Added((*n).clone())),
            (Some(o), None) => types.push(TypeChange::Removed((*o).clone())),
            (Some(o), Some(n)) => types.extend(type_change(o, n)),
            (None, None) => {}
        }
    }
    let or: BTreeMap<&str, &RelationDef> =
        old.relations.iter().map(|r| (r.name.as_str(), r)).collect();
    let nr: BTreeMap<&str, &RelationDef> =
        new.relations.iter().map(|r| (r.name.as_str(), r)).collect();
    let mut relations = Vec::new();
    for name in or
        .keys()
        .chain(nr.keys())
        .collect::<std::collections::BTreeSet<_>>()
    {
        match (or.get(name), nr.get(name)) {
            (None, Some(n)) => relations.push(RelationChange::Added((*n).clone())),
            (Some(o), None) => relations.push(RelationChange::Removed((*o).clone())),
            (Some(o), Some(n)) if o != n => {
                relations.push(RelationChange::Changed((*o).clone(), (*n).clone()));
            }
            _ => {}
        }
    }
    OntologyDiff { types, relations }
}

fn prop_line(p: &PropDef) -> String {
    format!(
        "{}: {}{}",
        p.name,
        kind_str(&p.kind),
        if p.required { " (required)" } else { "" }
    )
}

impl OntologyDiff {
    pub fn is_empty(&self) -> bool {
        self.types.is_empty() && self.relations.is_empty()
    }

    /// True when applying it cannot invalidate existing data: only additions, and added
    /// props are not required.
    pub fn is_backward_compatible(&self) -> bool {
        let types_ok = self.types.iter().all(|c| match c {
            TypeChange::Added(_) => true,
            TypeChange::Removed(_) => false,
            TypeChange::Changed {
                added_props,
                removed_props,
                changed_props,
                ..
            } => {
                removed_props.is_empty()
                    && changed_props.is_empty()
                    && added_props.iter().all(|p| !p.required)
            }
        });
        let rels_ok = self
            .relations
            .iter()
            .all(|c| matches!(c, RelationChange::Added(_)));
        types_ok && rels_ok
    }

    /// Human-readable, deterministic.
    pub fn render(&self) -> String {
        if self.is_empty() {
            return "no changes\n".to_owned();
        }
        let mut out = String::new();
        for c in &self.types {
            match c {
                TypeChange::Added(t) => {
                    out.push_str(&format!("+ type {}: {}\n", t.name, t.description));
                    for p in &t.props {
                        out.push_str(&format!("    + prop {}\n", prop_line(p)));
                    }
                }
                TypeChange::Removed(t) => out.push_str(&format!("- type {}\n", t.name)),
                TypeChange::Changed {
                    name,
                    added_props,
                    removed_props,
                    changed_props,
                    description_changed,
                } => {
                    out.push_str(&format!("~ type {name}\n"));
                    if *description_changed {
                        out.push_str("    ~ description\n");
                    }
                    for p in added_props {
                        out.push_str(&format!("    + prop {}\n", prop_line(p)));
                    }
                    for p in removed_props {
                        out.push_str(&format!("    - prop {}\n", p.name));
                    }
                    for (o, n) in changed_props {
                        out.push_str(&format!(
                            "    ~ prop {} -> {}\n",
                            prop_line(o),
                            prop_line(n)
                        ));
                    }
                }
            }
        }
        for c in &self.relations {
            match c {
                RelationChange::Added(r) => {
                    out.push_str(&format!("+ relation {}: {} -> {}\n", r.name, r.from, r.to));
                }
                RelationChange::Removed(r) => out.push_str(&format!("- relation {}\n", r.name)),
                RelationChange::Changed(o, n) => out.push_str(&format!(
                    "~ relation {}: {} -> {} became {} -> {}\n",
                    n.name, o.from, o.to, n.from, n.to
                )),
            }
        }
        out
    }
}
