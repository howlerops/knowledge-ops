#![allow(clippy::unwrap_used)]
mod common;
use common::*;
use ko_kernel::*;
use ko_ontology::*;
use serde_json::json;

#[test]
fn check_reports_all_issue_kinds() {
    let o = Ontology {
        types: vec![
            ty("Dup", vec![]),
            ty("Dup", vec![]),
            ty("Person", vec![]),
            ty("OntologyType", vec![]),
            ty("bad_name", vec![]),
            ty(
                "Thing",
                vec![
                    prop("a", PropKind::Text, false),
                    prop("a", PropKind::Number, false),
                    prop("r", PropKind::Ref("Nope".into()), false),
                ],
            ),
        ],
        relations: vec![
            rel("Bad-Name", "Thing", "Thing"),
            rel("about", "Thing", "Thing"),
            rel("ok", "Thing", "Ghost"),
            rel("ok", "Thing", "Thing"),
            rel("fine", "Person", "Thing"),
        ],
    };
    let issues = o.check().unwrap_err();
    for expected in [
        OntologyIssue::DuplicateType("Dup".into()),
        OntologyIssue::ReservedName("Person".into()),
        OntologyIssue::ReservedName("OntologyType".into()),
        OntologyIssue::BadTypeName("bad_name".into()),
        OntologyIssue::BadRelationName("Bad-Name".into()),
        OntologyIssue::BadRelationName("about".into()),
        OntologyIssue::DuplicateProp {
            ty: "Thing".into(),
            prop: "a".into(),
        },
        OntologyIssue::UnknownRefType {
            ty: "Thing".into(),
            prop: "r".into(),
            target: "Nope".into(),
        },
        OntologyIssue::UnknownRelationEnd {
            relation: "ok".into(),
            ty: "Ghost".into(),
        },
        OntologyIssue::DuplicateRelation("ok".into()),
    ] {
        assert!(
            issues.contains(&expected),
            "missing {expected:?} in {issues:?}"
        );
    }
    assert!(!issues.iter().any(
        |i| matches!(i, OntologyIssue::UnknownRelationEnd { relation, .. } if relation == "fine")
    ));
    assert!(sample().check().is_ok());
    assert!(Ontology::empty().check().is_ok());
    // Length limits.
    let long = Ontology {
        types: vec![ty(&format!("A{}", "b".repeat(64)), vec![])],
        relations: vec![],
    };
    assert!(long.check().is_err());
    let ok64 = Ontology {
        types: vec![ty(&format!("A{}", "b".repeat(63)), vec![])],
        relations: vec![],
    };
    assert!(ok64.check().is_ok());
}

#[test]
fn validate_node_kinds_required_unknown() {
    let o = Ontology {
        types: vec![ty(
            "Deal",
            vec![
                prop("title", PropKind::Text, true),
                prop("amount", PropKind::Number, false),
                prop("won", PropKind::Bool, false),
                prop("closed", PropKind::Date, false),
                prop(
                    "stage",
                    PropKind::Enum(vec!["open".into(), "lost".into()]),
                    false,
                ),
                prop("owner", PropKind::Ref("Person".into()), false),
            ],
        )],
        relations: vec![],
    };
    let good = node(
        "Deal",
        &[
            ("title", json!("Big")),
            ("amount", json!(12.5)),
            ("won", json!(true)),
            ("closed", json!("2024-01-02T03:04:05Z")),
            ("stage", json!("open")),
            ("owner", json!(PersonId::new())),
        ],
    );
    assert!(o.validate_node(&good).is_ok());

    let bad = node(
        "Deal",
        &[
            ("amount", json!("12")),
            ("won", json!("yes")),
            ("closed", json!("yesterday")),
            ("stage", json!("won")),
            ("owner", json!("not-a-uuid")),
            ("extra", json!(1)),
        ],
    );
    let issues = o.validate_node(&bad).unwrap_err();
    assert!(issues.contains(&OntologyIssue::MissingProp {
        ty: "Deal".into(),
        prop: "title".into()
    }));
    for p in ["amount", "won", "closed", "stage", "owner"] {
        assert!(
            issues
                .iter()
                .any(|i| matches!(i, OntologyIssue::WrongKind { prop, .. } if prop == p)),
            "no WrongKind for {p}"
        );
    }
    assert!(issues.contains(&OntologyIssue::UnknownProp {
        ty: "Deal".into(),
        prop: "extra".into()
    }));
    assert_eq!(issues.len(), 7);

    let unknown = node("Mystery", &[]);
    assert_eq!(
        o.validate_node(&unknown).unwrap_err(),
        vec![OntologyIssue::UnknownType("Mystery".into())]
    );
}

#[test]
fn kernel_nodes_always_valid() {
    let o = Ontology::empty();
    for name in KERNEL_TYPES {
        let n = node(name, &[("anything", json!([1, 2])), ("else", json!(null))]);
        assert!(o.validate_node(&n).is_ok(), "{name}");
        assert!(o.knows_type(name));
    }
    assert!(!o.knows_type("Customer"));
    assert!(sample().knows_type("Customer"));
}

#[test]
fn diff_and_backward_compatibility() {
    let old = sample();
    assert!(old.diff(&old).is_empty());
    assert!(old.diff(&old).is_backward_compatible());

    // Additions only: new type, new optional prop, new relation, description change.
    let mut add = old.clone();
    add.types
        .push(ty("Invoice", vec![prop("n", PropKind::Number, true)]));
    add.types[0].props.push(prop("note", PropKind::Text, false));
    add.types[0].description = "changed".into();
    add.relations.push(rel("bills", "Invoice", "Customer"));
    let d = old.diff(&add);
    assert!(!d.is_empty());
    assert!(d.is_backward_compatible());
    assert_eq!(d.types.len(), 2);
    assert!(
        matches!(&d.types[0], TypeChange::Changed { name, added_props, description_changed: true, .. }
        if name == "Customer" && added_props.len() == 1)
    );
    assert!(matches!(&d.types[1], TypeChange::Added(t) if t.name == "Invoice"));
    assert!(matches!(&d.relations[..], [RelationChange::Added(r)] if r.name == "bills"));

    // Required added prop is breaking.
    let mut req = old.clone();
    req.types[0].props.push(prop("must", PropKind::Text, true));
    assert!(!old.diff(&req).is_backward_compatible());

    // Removed type, removed prop, changed prop, removed/changed relation are breaking.
    let mut rm = old.clone();
    rm.types.remove(1);
    assert!(matches!(old.diff(&rm).types[0], TypeChange::Removed(_)));
    assert!(!old.diff(&rm).is_backward_compatible());

    let mut rp = old.clone();
    rp.types[0].props.remove(1);
    assert!(
        matches!(&old.diff(&rp).types[0], TypeChange::Changed { removed_props, .. } if removed_props.len() == 1)
    );
    assert!(!old.diff(&rp).is_backward_compatible());

    let mut cp = old.clone();
    cp.types[0].props[0].kind = PropKind::Number;
    assert!(
        matches!(&old.diff(&cp).types[0], TypeChange::Changed { changed_props, .. } if changed_props.len() == 1)
    );
    assert!(!old.diff(&cp).is_backward_compatible());

    let mut rr = old.clone();
    rr.relations.clear();
    assert!(matches!(
        old.diff(&rr).relations[0],
        RelationChange::Removed(_)
    ));
    assert!(!old.diff(&rr).is_backward_compatible());

    let mut rc = old.clone();
    rc.relations[0].to = "Project".into();
    assert!(matches!(
        old.diff(&rc).relations[0],
        RelationChange::Changed(..)
    ));
    assert!(!old.diff(&rc).is_backward_compatible());

    // Metadata-only change is still a change.
    let mut hl = old.clone();
    hl.types[0].half_life_days = Some(30.0);
    assert!(!old.diff(&hl).is_empty());
}

#[test]
fn render_is_deterministic() {
    let old = sample();
    let mut new = old.clone();
    new.types
        .push(ty("Invoice", vec![prop("n", PropKind::Number, true)]));
    new.types[0].props.remove(1);
    new.relations.clear();
    let a = old.diff(&new).render();
    let b = old.diff(&new).render();
    assert_eq!(a, b);
    assert!(a.contains("+ type Invoice"));
    assert!(a.contains("- prop tier"));
    assert!(a.contains("- relation works_for"));
    assert_eq!(old.describe(), old.clone().describe());
    // Order of input does not change describe.
    let mut rev = old.clone();
    rev.types.reverse();
    assert_eq!(old.describe(), rev.describe());
    assert!(old.describe().contains("type Customer"));
    assert!(
        old.describe()
            .contains("relation works_for: Person -> Customer")
    );
    assert_eq!(
        Ontology::empty().diff(&Ontology::empty()).render(),
        "no changes\n"
    );
}
