#![allow(clippy::unwrap_used)]

use chrono::{DateTime, TimeZone, Utc};
use ko_kernel::*;
use serde_json::json;

fn t() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 3, 4, 5, 6, 7).unwrap()
}

fn rt<T: KernelType + PartialEq + std::fmt::Debug + Clone>(value: T) {
    let labels = LabelSet::from_labels([Label::new("pii").unwrap(), Label::new("hr").unwrap()]);
    let scope = ScopeId::new();
    let rec = Record::new(value.clone())
        .with_labels(labels.clone())
        .with_scope(scope);
    let node = rec.to_node().unwrap();
    assert_eq!(node.ty.as_str(), T::TYPE);
    assert_eq!(node.id, value.node_id());
    assert!(!node.props.contains_key("id"));
    assert_eq!(node.labels, labels);
    assert!(node.scopes.contains(&scope));
    let back = Record::<T>::from_node(&node).unwrap();
    assert_eq!(back, rec);
    // Also bare record, through JSON text of the node.
    let bare = Record::new(value);
    let node: Node =
        serde_json::from_str(&serde_json::to_string(&bare.to_node().unwrap()).unwrap()).unwrap();
    assert_eq!(Record::<T>::from_node(&node).unwrap(), bare);
}

#[test]
fn record_roundtrip_all_types() {
    let person = PersonId::new();
    let claim = ClaimId::new();
    rt(Person {
        id: person,
        display_name: "Ada".into(),
        email: Some("ada@example.com".into()),
        manager: Some(PersonId::new()),
        locale: Some("en-GB".into()),
    });
    rt(Person {
        id: PersonId::new(),
        display_name: "Bob".into(),
        email: None,
        manager: None,
        locale: None,
    });
    rt(Team {
        id: TeamId::new(),
        name: "Platform".into(),
    });
    rt(Role {
        id: RoleId::new(),
        name: "Admin".into(),
        clearances: LabelSet::empty(),
    });
    rt(Goal {
        id: GoalId::new(),
        kind: GoalKind::Objective,
        title: "Grow".into(),
        description: "Grow ARR".into(),
        parent: Some(GoalId::new()),
    });
    rt(Source {
        id: SourceId::new(),
        kind: SourceKind::Other("fax".into()),
        uri: Some("https://example.com/a".into()),
        content: SourceContent::Inline {
            text: "hello".into(),
            language: "en".into(),
        },
        author: Some(person),
        captured_at: t(),
    });
    rt(Source {
        id: SourceId::new(),
        kind: SourceKind::InterviewTurn,
        uri: None,
        content: SourceContent::Shredded { at: t() },
        author: None,
        captured_at: t(),
    });
    rt(Document {
        id: DocumentId::new(),
        title: "Handbook".into(),
        uri: Some("gdrive://x".into()),
        connector: Some("gdrive".into()),
        mime: Some("application/pdf".into()),
    });
    rt(Interview {
        id: InterviewId::new(),
        interviewee: person,
        mode: InterviewMode::Voice,
        status: InterviewStatus::AwaitingApproval,
        topic: "onboarding".into(),
        language: "en".into(),
        created_at: t(),
        consent_at: Some(t()),
    });
    rt(Question {
        id: QuestionId::new(),
        text: "Who owns billing?".into(),
        status: QuestionStatus::Asked,
        priority: 0.75,
        target: Some(NodeId::new()),
    });
    rt(Answer {
        id: AnswerId::new(),
        question: QuestionId::new(),
        interview: Some(InterviewId::new()),
        source: SourceId::new(),
        text: "Team Blue".into(),
    });
    rt(Claim {
        id: claim,
        subject: NodeId::new(),
        predicate: "owns".into(),
        object: ClaimObject::Node(NodeId::new()),
        statement: "Blue owns billing".into(),
        kind: ClaimKind::Fact,
        status: ClaimStatus::Active,
        belief: LogOdds::from_probability(0.8),
        confidential: true,
        asserted_at: t(),
    });
    rt(Claim {
        id: ClaimId::new(),
        subject: NodeId::new(),
        predicate: "sentiment".into(),
        object: ClaimObject::Value(json!({"score": 3, "tags": ["a", "b"]})),
        statement: "Morale is low".into(),
        kind: ClaimKind::Perception,
        status: ClaimStatus::Superseded,
        belief: LogOdds::ZERO,
        confidential: false,
        asserted_at: t(),
    });
    rt(Conflict {
        id: ConflictId::new(),
        claims: vec![claim, ClaimId::new()],
        status: ConflictStatus::Resolved,
        owner: Some(person),
        summary: "Owners differ".into(),
        resolution: Some(Resolution {
            winner: Some(claim),
            note: "verified".into(),
            resolved_by: person,
            at: t(),
        }),
        opened_at: t(),
    });
    for kind in [
        ScopeKind::Tenant,
        ScopeKind::Team(TeamId::new()),
        ScopeKind::PersonProfile(person),
        ScopeKind::PersonPrivate(person),
        ScopeKind::Entity(NodeId::new()),
        ScopeKind::People(std::collections::BTreeSet::new()),
        ScopeKind::People([person, PersonId::new()].into_iter().collect()),
    ] {
        rt(Scope {
            id: ScopeId::new(),
            kind,
            name: "s".into(),
        });
    }
    for target in [
        PackTarget::Tenant,
        PackTarget::Node(NodeId::new()),
        PackTarget::Type(TypeName::new("Customer")),
        PackTarget::Goal(GoalId::new()),
    ] {
        rt(Pack {
            id: PackId::new(),
            scope: ScopeId::new(),
            target,
            label_set: LabelSet::from_labels([Label::new("finance").unwrap()]),
            summary: "summary".into(),
            citations: vec![claim],
            open_conflicts: vec![ConflictId::new()],
            built_at: t(),
            built_from: CommitId::new("abc123"),
        });
    }
    rt(Skill {
        id: SkillId::new(),
        name: "Weekly brief".into(),
        instructions: "Summarise".into(),
        tools: vec!["search".into()],
        triggers: vec![
            Trigger::OnDemand,
            Trigger::Schedule {
                cron: "0 9 * * 1".into(),
            },
            Trigger::GraphEvent {
                event: "conflict_opened".into(),
            },
        ],
        delivery: vec![
            Delivery::App,
            Delivery::Slack {
                channel: "#ops".into(),
            },
            Delivery::Mcp,
        ],
        actions: vec!["post".into()],
        audience_roles: vec![RoleId::new()],
        enabled: true,
    });
}

#[test]
fn record_type_mismatch() {
    let team = Team {
        id: TeamId::new(),
        name: "T".into(),
    };
    let node = Record::new(team).to_node().unwrap();
    assert_eq!(
        Record::<Role>::from_node(&node),
        Err(KernelError::TypeMismatch {
            expected: "Role".into(),
            found: "Team".into()
        })
    );

    // Right type, bad props -> Decode.
    let mut bad = node.clone();
    bad.props.remove("name");
    assert!(matches!(
        Record::<Team>::from_node(&bad),
        Err(KernelError::Decode(_))
    ));
}

#[test]
fn deterministic_json() {
    let mk = || {
        let mut node = Record::new(Claim {
            id: ClaimId::from_uuid(uuid::Uuid::nil()),
            subject: NodeId::from_uuid(uuid::Uuid::nil()),
            predicate: "p".into(),
            object: ClaimObject::Value(json!({"z": 1, "a": {"y": 2, "b": 3}})),
            statement: "s".into(),
            kind: ClaimKind::Fact,
            status: ClaimStatus::Active,
            belief: LogOdds::new(1.0),
            confidential: false,
            asserted_at: t(),
        })
        .to_node()
        .unwrap();
        // Insert props in a different order each time via extra keys.
        node.props.insert("zz".into(), json!(1));
        node.props.insert("aa".into(), json!(2));
        node
    };
    let (a, b) = (mk(), mk());
    assert_eq!(
        serde_json::to_string(&a).unwrap(),
        serde_json::to_string(&b).unwrap()
    );
    let s = serde_json::to_string(&a).unwrap();
    // Keys within props appear in sorted order.
    let pos = |k: &str| s.find(&format!("\"{k}\":")).unwrap();
    assert!(pos("aa") < pos("asserted_at") && pos("asserted_at") < pos("zz"));
    assert!(s.contains("{\"a\":{\"b\":3,\"y\":2},\"z\":1}"));

    let from = NodeId::from_uuid(uuid::Uuid::nil());
    let mut e1 = Edge::new(ABOUT, from, from);
    let mut e2 = e1.clone();
    e1.props.insert("b".into(), json!(1));
    e1.props.insert("a".into(), json!(2));
    e2.props.insert("a".into(), json!(2));
    e2.props.insert("b".into(), json!(1));
    assert_eq!(
        serde_json::to_string(&e1).unwrap(),
        serde_json::to_string(&e2).unwrap()
    );
    assert!(Edge::new(ABOUT, from, from).props.is_empty());
    assert_ne!(
        Edge::new(ABOUT, from, from).id,
        Edge::new(ABOUT, from, from).id
    );
}

#[test]
fn ledger_meta_serde() {
    let meta = CommitMeta {
        actor: Actor::Agent {
            agent: AgentId::new(),
            on_behalf_of: PersonId::new(),
        },
        cause: Cause::System {
            job: "ingest".into(),
        },
        message: "m".into(),
        derived_from: vec![SourceId::new()],
        at: t(),
    };
    let back: CommitMeta = serde_json::from_str(&serde_json::to_string(&meta).unwrap()).unwrap();
    assert_eq!(back, meta);
    assert_eq!(CommitId::new("x").to_string(), "x");
}

#[test]
fn canonical_json_sorts_nested_keys() {
    let value = json!({
        "z": 1,
        "a": {"y": 2, "b": 3},
        "arr": [{"d": 1, "c": 2}, 5, "x"],
    });
    assert_eq!(
        canonical_json(&value).unwrap(),
        r#"{"a":{"b":3,"y":2},"arr":[{"c":2,"d":1},5,"x"],"z":1}"#
    );

    // Canonicalising in place gives the same result and is idempotent.
    let mut once = value.clone();
    canonicalize(&mut once);
    let mut twice = once.clone();
    canonicalize(&mut twice);
    assert_eq!(once, twice);
    assert_eq!(
        serde_json::to_string(&once).unwrap(),
        canonical_json(&value).unwrap()
    );

    // Arrays keep their order.
    assert_eq!(canonical_json(&json!([3, 1, 2])).unwrap(), "[3,1,2]");
}

#[test]
fn node_serialisation_independent_of_insertion_order() {
    // Same nested objects, with keys inserted in opposite orders.
    let mut outer_a = serde_json::Map::new();
    outer_a.insert("b".into(), json!(1));
    outer_a.insert("a".into(), json!({"y": 2, "x": 3}));
    let mut outer_b = serde_json::Map::new();
    outer_b.insert("a".into(), json!({"x": 3, "y": 2}));
    outer_b.insert("b".into(), json!(1));

    let from = NodeId::from_uuid(uuid::Uuid::nil());
    let mut edge_a = Edge::new(ABOUT, from, from);
    let mut edge_b = edge_a.clone();
    edge_a
        .props
        .insert("m".into(), serde_json::Value::Object(outer_a.clone()));
    edge_b
        .props
        .insert("m".into(), serde_json::Value::Object(outer_b.clone()));

    let mut node_a = Record::new(Team {
        id: TeamId::from_uuid(uuid::Uuid::nil()),
        name: "T".into(),
    })
    .to_node()
    .unwrap();
    let mut node_b = node_a.clone();
    node_a
        .props
        .insert("m".into(), serde_json::Value::Object(outer_a));
    node_b
        .props
        .insert("m".into(), serde_json::Value::Object(outer_b));

    // Equality ignores key insertion order.
    assert_eq!(node_a, node_b);
    assert_eq!(edge_a, edge_b);

    // And the serialised bytes are identical and sorted at every depth.
    let sa = serde_json::to_string(&node_a).unwrap();
    assert_eq!(sa, serde_json::to_string(&node_b).unwrap());
    assert!(sa.contains(r#""m":{"a":{"x":3,"y":2},"b":1}"#));
    assert_eq!(
        serde_json::to_string(&edge_a).unwrap(),
        serde_json::to_string(&edge_b).unwrap()
    );
    assert!(
        serde_json::to_string(&edge_a)
            .unwrap()
            .contains(r#""m":{"a":{"x":3,"y":2},"b":1}"#)
    );
}

#[test]
fn to_node_canonicalises_props() {
    let node = Record::new(Claim {
        id: ClaimId::from_uuid(uuid::Uuid::nil()),
        subject: NodeId::from_uuid(uuid::Uuid::nil()),
        predicate: "p".into(),
        object: ClaimObject::Value(json!({"z": {"b": 1, "a": 2}, "a": 0})),
        statement: "s".into(),
        kind: ClaimKind::Fact,
        status: ClaimStatus::Active,
        belief: LogOdds::ZERO,
        confidential: false,
        asserted_at: t(),
    })
    .to_node()
    .unwrap();
    let stored = node.props.get("object").unwrap();
    assert_eq!(
        serde_json::to_string(stored).unwrap(),
        r#"{"value":{"a":0,"z":{"a":2,"b":1}}}"#
    );
}

#[test]
fn people_scope_roundtrip() {
    let set: std::collections::BTreeSet<PersonId> =
        [PersonId::new(), PersonId::new()].into_iter().collect();
    let kind = ScopeKind::People(set);
    let json = serde_json::to_string(&kind).unwrap();
    assert_eq!(serde_json::from_str::<ScopeKind>(&json).unwrap(), kind);
    rt(Scope {
        id: ScopeId::new(),
        kind,
        name: "thread".into(),
    });
}
