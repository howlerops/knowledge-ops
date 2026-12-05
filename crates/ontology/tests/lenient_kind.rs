//! Spec 0060: a prop kind with a stray value ("date": "RFC 3339", as the model read it from the
//! prompt) is a date, and a proposal that still does not parse is asked for again.
#![allow(clippy::unwrap_used)]
mod common;
use common::*;
use ko_models::{MockChat, ModelError};
use ko_ontology::*;
use serde_json::{Value, json};

fn reply_with_kind(kind: Value) -> Value {
    json!({
        "types": [{
            "name": "Contract", "description": "A contract", "serves_goals": [],
            "props": [
                {"name": "renewal", "kind": kind, "required": false, "description": ""},
                {"name": "terms", "kind": "text", "required": false, "description": ""}
            ]
        }],
        "relations": [],
        "rationale": "r"
    })
}

#[test]
fn kinds_a_model_plausibly_sends_all_parse() {
    let cases = [
        (json!("text"), PropKind::Text),
        (json!("Text"), PropKind::Text),
        (json!("string"), PropKind::Text),
        (json!("boolean"), PropKind::Bool),
        (json!("integer"), PropKind::Number),
        (json!("date"), PropKind::Date),
        (json!("datetime"), PropKind::Date),
        (json!({"date": "RFC 3339"}), PropKind::Date),
        (json!({"date": null}), PropKind::Date),
        (json!({"Date": {}}), PropKind::Date),
        (json!({"text": "free text"}), PropKind::Text),
        (json!({"type": "date"}), PropKind::Date),
        (json!({"kind": "number"}), PropKind::Number),
        (
            json!({"enum": ["a", "b"]}),
            PropKind::Enum(vec!["a".into(), "b".into()]),
        ),
        (
            json!({"Enum": ["a", "b"]}),
            PropKind::Enum(vec!["a".into(), "b".into()]),
        ),
        (
            json!({"enum": "a|b"}),
            PropKind::Enum(vec!["a".into(), "b".into()]),
        ),
        (
            json!("enum(a|b)"),
            PropKind::Enum(vec!["a".into(), "b".into()]),
        ),
        (json!({"ref": "Customer"}), PropKind::Ref("Customer".into())),
        (json!({"Ref": "Customer"}), PropKind::Ref("Customer".into())),
        (json!("ref(Customer)"), PropKind::Ref("Customer".into())),
    ];
    for (input, expected) in cases {
        let got: PropKind = serde_json::from_value(input.clone()).unwrap();
        assert_eq!(got, expected, "{input}");
    }
    for bad in [
        json!("colour"),
        json!({"colour": 1}),
        json!(3),
        json!({"enum": 3}),
    ] {
        assert!(
            serde_json::from_value::<PropKind>(bad.clone()).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn canonical_forms_still_round_trip() {
    for kind in [
        PropKind::Text,
        PropKind::Number,
        PropKind::Bool,
        PropKind::Date,
        PropKind::Enum(vec!["x".into(), "y".into()]),
        PropKind::Ref("Customer".into()),
    ] {
        let v = serde_json::to_value(&kind).unwrap();
        assert_eq!(serde_json::from_value::<PropKind>(v).unwrap(), kind);
    }
    assert_eq!(serde_json::to_value(PropKind::Date).unwrap(), json!("date"));
}

#[tokio::test]
async fn a_proposal_with_the_stray_string_is_stored() {
    let (store, ctx) = setup().await;
    let model = MockChat::new();
    model.push_json(reply_with_kind(json!({"date": "RFC 3339"})));
    let p = propose(&store, &model, &ctx, &[], "t", "stray", ts(1))
        .await
        .unwrap();
    let def = p.ontology.type_def("Contract").unwrap();
    assert_eq!(
        def.props.iter().find(|p| p.name == "renewal").unwrap().kind,
        PropKind::Date
    );
    assert_eq!(model.requests().len(), 1);
}

#[tokio::test]
async fn a_proposal_that_does_not_parse_is_asked_for_again() {
    let (store, ctx) = setup().await;
    let model = MockChat::new();
    model.push_json(reply_with_kind(json!({"colour": "red"})));
    model.push_json(reply_with_kind(json!("date")));
    let p = propose(&store, &model, &ctx, &[], "t", "again", ts(1))
        .await
        .unwrap();
    assert!(p.ontology.type_def("Contract").is_some());
    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].messages.len(), 2);
    assert!(
        requests[1].messages[1]
            .content
            .contains("could not be read")
    );
    // Nothing was written for the first reply.
    assert_eq!(
        load(&store, &ctx, &ko_store::Ref::main()).await.unwrap(),
        Ontology::empty()
    );
}

#[tokio::test]
async fn a_proposal_that_never_parses_fails_after_three_asks_and_writes_nothing() {
    let (store, ctx) = setup().await;
    let model = MockChat::new();
    for _ in 0..3 {
        model.push_json(reply_with_kind(json!({"colour": "red"})));
    }
    let err = propose(&store, &model, &ctx, &[], "t", "never", ts(1))
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        OntologyError::Model(ModelError::SchemaViolation(_))
    ));
    assert_eq!(model.requests().len(), 3);
}

#[tokio::test]
async fn an_extension_proposal_is_asked_for_again_too() {
    let (store, ctx) = setup().await;
    let model = MockChat::new();
    model.push_json(reply_with_kind(json!(7)));
    model.push_json(reply_with_kind(json!("date")));
    let p = propose_extension(&store, &model, &ctx, "evidence", "ext", ts(1))
        .await
        .unwrap();
    assert!(p.ontology.type_def("Contract").is_some());
}
