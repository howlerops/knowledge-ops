use std::collections::BTreeSet;

use chrono::DateTime;
use ko_kernel::{GoalId, KERNEL_EDGES, KERNEL_TYPES, Node};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::diff::OntologyDiff;
use crate::error::OntologyIssue;

/// Built-in domain type for subjects that no defined type fits. Always valid; carries `name` only.
pub const TOPIC_TYPE: &str = "Topic";
/// Built-in text prop every domain entity has, whether or not its type defines it.
pub const NAME_PROP: &str = "name";
/// Node type holding a `TypeDef`.
pub const ONTOLOGY_TYPE: &str = "OntologyType";
/// Node type holding a `RelationDef`.
pub const ONTOLOGY_RELATION: &str = "OntologyRelation";

/// The kind of a prop. Serialises as `"text"`, `"number"`, `"bool"`, `"date"`,
/// `{"enum": [..]}` or `{"ref": "Type"}`; on input the forms a model plausibly sends are
/// accepted too (see `PropKind::from_json`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PropKind {
    Text,
    Number,
    Bool,
    Date,
    Enum(Vec<String>),
    /// Name of the referenced type.
    Ref(String),
}

impl<'de> Deserialize<'de> for PropKind {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        PropKind::from_json(&value).map_err(serde::de::Error::custom)
    }
}

impl PropKind {
    /// Reads a kind from what a model sends. Besides the canonical forms: any letter case and
    /// the common names (`string`, `boolean`, `datetime`, `integer`, ...); a one-key object
    /// naming a plain kind with a stray value (`{"date": "RFC 3339"}`, which a model writes
    /// after the prompt's "date (RFC 3339)"); `{"type": "date"}` and `{"kind": "date"}`;
    /// `{"enum": "a|b"}`; and the described forms `enum(a|b)` and `ref(Type)`.
    pub fn from_json(value: &Value) -> Result<Self, String> {
        match value {
            Value::String(s) => {
                Self::from_name(s).ok_or_else(|| format!("unknown prop kind {s:?}"))
            }
            Value::Object(map) => {
                let lower: Vec<(String, &Value)> = map
                    .iter()
                    .map(|(k, v)| (k.trim().to_lowercase(), v))
                    .collect();
                let get = |key: &str| lower.iter().find(|(k, _)| k == key).map(|(_, v)| *v);
                if let Some(v) = get("enum") {
                    return match v {
                        Value::Array(items) => Ok(PropKind::Enum(
                            items
                                .iter()
                                .map(|i| match i {
                                    Value::String(s) => s.clone(),
                                    other => other.to_string(),
                                })
                                .collect(),
                        )),
                        Value::String(s) => Ok(PropKind::Enum(split_values(s))),
                        _ => Err("enum needs a list of values".to_owned()),
                    };
                }
                if let Some(v) = get("ref") {
                    return match v {
                        Value::String(s) if !s.trim().is_empty() => {
                            Ok(PropKind::Ref(s.trim().to_owned()))
                        }
                        _ => Err("ref needs a type name".to_owned()),
                    };
                }
                for key in ["type", "kind"] {
                    if let Some(v) = get(key) {
                        return Self::from_json(v);
                    }
                }
                // `{"date": ...}`: the key names the kind, the value is a stray note.
                lower
                    .iter()
                    .find_map(|(k, _)| Self::from_name(k))
                    .ok_or_else(|| "unknown prop kind object".to_owned())
            }
            other => Err(format!(
                "prop kind must be a string or an object, got {other}"
            )),
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        let n = name.trim().to_lowercase();
        if let Some(inner) = n.strip_prefix("enum(").and_then(|r| r.strip_suffix(')')) {
            return Some(PropKind::Enum(split_values(inner)));
        }
        if let Some(inner) = name
            .trim()
            .get(..4)
            .filter(|p| p.eq_ignore_ascii_case("ref("))
            .and_then(|_| name.trim()[4..].strip_suffix(')'))
        {
            let t = inner.trim();
            return (!t.is_empty()).then(|| PropKind::Ref(t.to_owned()));
        }
        match n.as_str() {
            "text" | "string" | "str" | "markdown" => Some(PropKind::Text),
            "number" | "numeric" | "integer" | "int" | "float" | "double" | "decimal" => {
                Some(PropKind::Number)
            }
            "bool" | "boolean" => Some(PropKind::Bool),
            "date" | "datetime" | "date-time" | "date_time" | "timestamp" | "time" => {
                Some(PropKind::Date)
            }
            _ => None,
        }
    }
}

fn split_values(s: &str) -> Vec<String> {
    s.split(['|', ','])
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .collect()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PropDef {
    pub name: String,
    pub kind: PropKind,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypeDef {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub props: Vec<PropDef>,
    #[serde(default)]
    pub serves_goals: Vec<GoalId>,
    #[serde(default)]
    pub half_life_days: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RelationDef {
    pub name: String,
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Ontology {
    pub types: Vec<TypeDef>,
    pub relations: Vec<RelationDef>,
}

pub(crate) fn kind_str(kind: &PropKind) -> String {
    match kind {
        PropKind::Text => "text".to_owned(),
        PropKind::Number => "number".to_owned(),
        PropKind::Bool => "bool".to_owned(),
        PropKind::Date => "date".to_owned(),
        PropKind::Enum(values) => format!("enum({})", values.join("|")),
        PropKind::Ref(t) => format!("ref({t})"),
    }
}

fn is_reserved(name: &str) -> bool {
    KERNEL_TYPES.contains(&name) || name == ONTOLOGY_TYPE || name == ONTOLOGY_RELATION
}

/// `^[A-Z][A-Za-z0-9]{0,63}$`
fn valid_type_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_uppercase())
        && name.len() <= 64
        && chars.all(|c| c.is_ascii_alphanumeric())
}

/// `^[a-z][a-z0-9_]{0,63}$`
fn valid_relation_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase())
        && name.len() <= 64
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

impl Ontology {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn type_def(&self, name: &str) -> Option<&TypeDef> {
        self.types.iter().find(|t| t.name == name)
    }

    /// True for kernel types, the built-in `Topic` and defined domain types.
    pub fn knows_type(&self, name: &str) -> bool {
        KERNEL_TYPES.contains(&name) || name == TOPIC_TYPE || self.type_def(name).is_some()
    }

    /// True for the built-in `Topic` and defined domain types (not kernel types).
    pub fn is_domain_type(&self, name: &str) -> bool {
        name == TOPIC_TYPE || self.type_def(name).is_some()
    }

    /// Sort types and relations by name.
    pub fn sorted(mut self) -> Self {
        self.types.sort_by(|a, b| a.name.cmp(&b.name));
        self.relations.sort_by(|a, b| a.name.cmp(&b.name));
        self
    }

    /// Structural rules. Returns every issue found.
    pub fn check(&self) -> Result<(), Vec<OntologyIssue>> {
        let mut issues = Vec::new();
        let mut seen = BTreeSet::new();
        for t in &self.types {
            if !seen.insert(t.name.as_str()) {
                issues.push(OntologyIssue::DuplicateType(t.name.clone()));
                continue;
            }
            if is_reserved(&t.name) || t.name == TOPIC_TYPE {
                issues.push(OntologyIssue::ReservedName(t.name.clone()));
            } else if !valid_type_name(&t.name) {
                issues.push(OntologyIssue::BadTypeName(t.name.clone()));
            }
            let mut props = BTreeSet::new();
            for p in &t.props {
                if !props.insert(p.name.as_str()) {
                    issues.push(OntologyIssue::DuplicateProp {
                        ty: t.name.clone(),
                        prop: p.name.clone(),
                    });
                }
                if p.name == NAME_PROP && p.kind != PropKind::Text {
                    issues.push(OntologyIssue::NameNotText(t.name.clone()));
                }
                if let PropKind::Ref(target) = &p.kind
                    && !self.knows_type(target)
                {
                    issues.push(OntologyIssue::UnknownRefType {
                        ty: t.name.clone(),
                        prop: p.name.clone(),
                        target: target.clone(),
                    });
                }
            }
        }
        let mut rels = BTreeSet::new();
        for r in &self.relations {
            if !rels.insert(r.name.as_str()) {
                issues.push(OntologyIssue::DuplicateRelation(r.name.clone()));
                continue;
            }
            if !valid_relation_name(&r.name) || KERNEL_EDGES.contains(&r.name.as_str()) {
                issues.push(OntologyIssue::BadRelationName(r.name.clone()));
            }
            for end in [&r.from, &r.to] {
                if !self.knows_type(end) {
                    issues.push(OntologyIssue::UnknownRelationEnd {
                        relation: r.name.clone(),
                        ty: end.clone(),
                    });
                } else if KERNEL_TYPES.contains(&end.as_str()) && end != "Person" {
                    issues.push(OntologyIssue::KernelRelationEnd {
                        relation: r.name.clone(),
                        ty: end.clone(),
                    });
                }
            }
        }
        if issues.is_empty() {
            Ok(())
        } else {
            Err(issues)
        }
    }

    /// Validates a domain node's props against its `TypeDef`. Kernel-typed nodes (and the
    /// ontology's own storage nodes) always pass.
    pub fn validate_node(&self, node: &Node) -> Result<(), Vec<OntologyIssue>> {
        let ty = node.ty.as_str();
        if is_reserved(ty) {
            return Ok(());
        }
        if ty == TOPIC_TYPE {
            let mut issues = check_name(&node.props, ty).err().unwrap_or_default();
            for key in node.props.keys().filter(|k| *k != NAME_PROP) {
                issues.push(OntologyIssue::UnknownProp {
                    ty: ty.to_owned(),
                    prop: key.clone(),
                });
            }
            return if issues.is_empty() {
                Ok(())
            } else {
                Err(issues)
            };
        }
        let Some(def) = self.type_def(ty) else {
            return Err(vec![OntologyIssue::UnknownType(ty.to_owned())]);
        };
        let mut issues = Vec::new();
        for p in &def.props {
            if p.name == NAME_PROP {
                continue;
            }
            match node.props.get(&p.name) {
                None | Some(Value::Null) => {
                    if p.required {
                        issues.push(OntologyIssue::MissingProp {
                            ty: def.name.clone(),
                            prop: p.name.clone(),
                        });
                    }
                }
                Some(v) => {
                    if !value_matches(&p.kind, v) {
                        issues.push(OntologyIssue::WrongKind {
                            ty: def.name.clone(),
                            prop: p.name.clone(),
                            expected: kind_str(&p.kind),
                        });
                    }
                }
            }
        }
        if let Err(mut name_issues) = check_name(&node.props, ty) {
            issues.append(&mut name_issues);
        }
        for key in node.props.keys() {
            if key != NAME_PROP && !def.props.iter().any(|p| &p.name == key) {
                issues.push(OntologyIssue::UnknownProp {
                    ty: def.name.clone(),
                    prop: key.clone(),
                });
            }
        }
        if issues.is_empty() {
            Ok(())
        } else {
            Err(issues)
        }
    }

    pub fn diff(&self, newer: &Ontology) -> OntologyDiff {
        crate::diff::diff(self, newer)
    }

    /// Compact deterministic text description for prompts.
    pub fn describe(&self) -> String {
        let sorted = self.clone().sorted();
        if sorted.types.is_empty() && sorted.relations.is_empty() {
            return format!("(empty ontology)\n{BUILTIN_NOTE}");
        }
        let mut out = String::new();
        for t in &sorted.types {
            out.push_str(&format!("type {}: {}", t.name, t.description));
            if let Some(h) = t.half_life_days {
                out.push_str(&format!(" [half_life_days={h}]"));
            }
            if !t.serves_goals.is_empty() {
                let goals: Vec<String> = t.serves_goals.iter().map(ToString::to_string).collect();
                out.push_str(&format!(" [serves_goals={}]", goals.join(",")));
            }
            out.push('\n');
            for p in t.props.iter().filter(|p| p.name != NAME_PROP) {
                out.push_str(&format!(
                    "  - {}: {}{} {}\n",
                    p.name,
                    kind_str(&p.kind),
                    if p.required { " (required)" } else { "" },
                    p.description
                ));
            }
        }
        out.push_str(BUILTIN_NOTE);
        for r in &sorted.relations {
            out.push_str(&format!(
                "relation {}: {} -> {} {}\n",
                r.name, r.from, r.to, r.description
            ));
        }
        out
    }
}

const BUILTIN_NOTE: &str = "Every entity also has a built-in text prop `name` (do not define it). \
The built-in type Topic (only `name`) is for use only when no defined type fits.\n";

fn check_name(props: &ko_kernel::Props, ty: &str) -> Result<(), Vec<OntologyIssue>> {
    match props.get(NAME_PROP) {
        Some(Value::String(_)) | None => Ok(()),
        Some(_) => Err(vec![OntologyIssue::WrongKind {
            ty: ty.to_owned(),
            prop: NAME_PROP.to_owned(),
            expected: "text".to_owned(),
        }]),
    }
}

/// True when `v` is acceptable for a prop of `kind`.
pub fn value_matches_kind(kind: &PropKind, v: &Value) -> bool {
    value_matches(kind, v)
}

fn value_matches(kind: &PropKind, v: &Value) -> bool {
    match kind {
        PropKind::Text => v.is_string(),
        PropKind::Number => v.is_number(),
        PropKind::Bool => v.is_boolean(),
        PropKind::Date => v.as_str().is_some_and(|s| {
            DateTime::parse_from_rfc3339(s).is_ok()
                || chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
        }),
        PropKind::Enum(values) => v.as_str().is_some_and(|s| values.iter().any(|x| x == s)),
        PropKind::Ref(_) => v.as_str().is_some_and(|s| uuid::Uuid::parse_str(s).is_ok()),
    }
}
