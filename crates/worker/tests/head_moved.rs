#![allow(clippy::unwrap_used)]
//! Spec 0105: `RuntimeError::is_head_moved` finds `StoreError::HeadMoved` however deeply an
//! engine error wraps it, for every engine error type the runtime carries.

use ko_answer::AnswerError;
use ko_belief::BeliefError;
use ko_chat::ChatError;
use ko_conflict::ConflictError;
use ko_connectors::ConnectorError;
use ko_files::FilesError;
use ko_graph::GraphError;
use ko_index::IndexError;
use ko_interview::{IngestError, InterviewError};
use ko_ontology::OntologyError;
use ko_packs::PackError;
use ko_skills::SkillError;
use ko_store::StoreError;
use ko_worker::RuntimeError;

fn moved() -> StoreError {
    StoreError::HeadMoved {
        expected: "the head read".to_owned(),
        actual: "a newer head".to_owned(),
    }
}

fn other() -> StoreError {
    StoreError::Backend("disk full".to_owned())
}

fn graph(s: StoreError) -> GraphError {
    GraphError::Store(s)
}

/// Every way an engine error can hold a store error, built for one store error.
fn all(s: impl Fn() -> StoreError) -> Vec<(&'static str, RuntimeError)> {
    let g = || graph(s());
    let pack = || PackError::Graph(g());
    let ontology = || OntologyError::Store(s());
    let belief = || BeliefError::Graph(g());
    let conflict = || ConflictError::Graph(g());
    let answer = || AnswerError::Pack(pack());
    let interview = || InterviewError::Ontology(ontology());
    vec![
        ("store", RuntimeError::Store(s())),
        ("graph", RuntimeError::Graph(g())),
        ("ontology", RuntimeError::Ontology(ontology())),
        (
            "belief store",
            RuntimeError::Belief(BeliefError::Store(s())),
        ),
        ("belief graph", RuntimeError::Belief(belief())),
        (
            "conflict store",
            RuntimeError::Conflict(ConflictError::Store(s())),
        ),
        ("conflict graph", RuntimeError::Conflict(conflict())),
        (
            "interview store",
            RuntimeError::Interview(InterviewError::Store(s())),
        ),
        (
            "interview graph",
            RuntimeError::Interview(InterviewError::Graph(g())),
        ),
        ("interview ontology", RuntimeError::Interview(interview())),
        (
            "ingest store",
            RuntimeError::Ingest(IngestError::Store(s())),
        ),
        (
            "ingest graph",
            RuntimeError::Ingest(IngestError::Graph(g())),
        ),
        (
            "ingest ontology",
            RuntimeError::Ingest(IngestError::Ontology(ontology())),
        ),
        (
            "ingest conflict store",
            RuntimeError::Ingest(IngestError::Conflict(ConflictError::Store(s()))),
        ),
        (
            "ingest conflict graph",
            RuntimeError::Ingest(IngestError::Conflict(conflict())),
        ),
        (
            "ingest belief store",
            RuntimeError::Ingest(IngestError::Belief(BeliefError::Store(s()))),
        ),
        (
            "ingest belief graph",
            RuntimeError::Ingest(IngestError::Belief(belief())),
        ),
        (
            "ingest pack store",
            RuntimeError::Ingest(IngestError::Pack(PackError::Store(s()))),
        ),
        (
            "ingest pack graph",
            RuntimeError::Ingest(IngestError::Pack(pack())),
        ),
        (
            "answer store",
            RuntimeError::Answer(AnswerError::Store(s())),
        ),
        (
            "answer graph",
            RuntimeError::Answer(AnswerError::Graph(g())),
        ),
        (
            "answer ontology",
            RuntimeError::Answer(AnswerError::Ontology(ontology())),
        ),
        ("answer pack", RuntimeError::Answer(answer())),
        ("pack store", RuntimeError::Pack(PackError::Store(s()))),
        ("pack graph", RuntimeError::Pack(pack())),
        ("chat store", RuntimeError::Chat(ChatError::Store(s()))),
        ("chat graph", RuntimeError::Chat(ChatError::Graph(g()))),
        (
            "chat answer",
            RuntimeError::Chat(ChatError::Answer(answer())),
        ),
        ("skill store", RuntimeError::Skill(SkillError::Store(s()))),
        ("skill graph", RuntimeError::Skill(SkillError::Graph(g()))),
        (
            "skill answer",
            RuntimeError::Skill(SkillError::Answer(answer())),
        ),
        (
            "skill conflict",
            RuntimeError::Skill(SkillError::Conflict(conflict())),
        ),
        (
            "skill interview",
            RuntimeError::Skill(SkillError::Interview(interview())),
        ),
        ("files store", RuntimeError::Files(FilesError::Store(s()))),
        ("files graph", RuntimeError::Files(FilesError::Graph(g()))),
        (
            "connector store",
            RuntimeError::Connector(ConnectorError::Store(s())),
        ),
        (
            "connector graph",
            RuntimeError::Connector(ConnectorError::Graph(g())),
        ),
        ("index store", RuntimeError::Index(IndexError::Store(s()))),
    ]
}

#[test]
fn head_moved_is_found_inside_every_engine_error() {
    let missed: Vec<&str> = all(moved)
        .into_iter()
        .filter(|(_, e)| !e.is_head_moved())
        .map(|(name, _)| name)
        .collect();
    assert!(
        missed.is_empty(),
        "not recognised as head moved: {missed:?}"
    );
}

#[test]
fn another_store_error_is_never_head_moved() {
    let wrong: Vec<&str> = all(other)
        .into_iter()
        .filter(|(_, e)| e.is_head_moved())
        .map(|(name, _)| name)
        .collect();
    assert!(wrong.is_empty(), "wrongly head moved: {wrong:?}");
}

#[test]
fn errors_without_a_store_error_are_not_head_moved() {
    assert!(!RuntimeError::NoVault.is_head_moved());
    assert!(!RuntimeError::UnknownConnector("x".to_owned()).is_head_moved());
    assert!(
        !RuntimeError::Ingest(IngestError::UnknownSource(ko_kernel::SourceId::new()))
            .is_head_moved()
    );
}
