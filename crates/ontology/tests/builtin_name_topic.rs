#![allow(clippy::unwrap_used)]
mod common;
use common::*;
use ko_kernel::*;
use ko_ontology::*;
use serde_json::{Value, json};

fn customer() -> Ontology {
    Ontology {
        types: vec![ty("Customer", vec![prop("renewal", PropKind::Date, false)])],
        relations: vec![],
    }
}

fn n(ty: &str, props: Value) -> Node {
    let Value::Object(map) = props else {
        panic!("props must be an object")
    };
    Node {
        id: NodeId::new(),
        ty: TypeName::new(ty),
        props: map.into_iter().collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

#[test]
fn name_is_builtin_on_every_domain_type() {
    let o = customer();
    assert!(
        o.validate_node(&n("Customer", json!({"name": "Contoso"})))
            .is_ok()
    );
    assert!(o.validate_node(&n("Customer", json!({"name": 5}))).is_err());
    assert!(
        o.validate_node(&n("Customer", json!({"name": "A", "bogus": 1})))
            .is_err()
    );
    assert!(o.describe().contains("`name`"));
}

#[test]
fn topic_is_always_valid_and_described() {
    let o = Ontology::empty();
    assert!(
        o.validate_node(&n("Topic", json!({"name": "Rebates"})))
            .is_ok()
    );
    assert!(
        o.validate_node(&n("Topic", json!({"name": "R", "x": 1})))
            .is_err()
    );
    assert!(o.knows_type("Topic"));
    assert!(o.is_domain_type("Topic"));
    assert!(o.describe().contains("Topic"));
    let defining = Ontology {
        types: vec![ty("Topic", vec![])],
        relations: vec![],
    };
    assert!(defining.check().is_err());
}

#[test]
fn check_flags_non_text_name_and_kernel_relation_ends() {
    let o = Ontology {
        types: vec![
            ty("Delivery", vec![prop("name", PropKind::Number, false)]),
            ty("Depot", vec![prop("name", PropKind::Text, false)]),
        ],
        relations: vec![
            rel("delivered_by_depot", "Delivery", "Source"),
            rel("run_by", "Depot", "Person"),
        ],
    };
    let issues = o.check().unwrap_err();
    assert!(issues.contains(&OntologyIssue::NameNotText("Delivery".into())));
    assert!(issues.contains(&OntologyIssue::KernelRelationEnd {
        relation: "delivered_by_depot".into(),
        ty: "Source".into()
    }));
    assert_eq!(issues.len(), 2, "{issues:?}");
}

#[test]
fn date_accepts_rfc3339_and_plain_dates_only() {
    let o = customer();
    for ok in ["2026-01-15", "2026-01-15T00:00:00Z"] {
        assert!(
            o.validate_node(&n("Customer", json!({"name": "C", "renewal": ok})))
                .is_ok(),
            "{ok}"
        );
    }
    for bad in ["every January", "15/01/2026"] {
        assert!(
            o.validate_node(&n("Customer", json!({"name": "C", "renewal": bad})))
                .is_err(),
            "{bad}"
        );
    }
}
