#![allow(clippy::unwrap_used)]

use std::collections::HashSet;

use ko_kernel::*;

#[test]
fn kernel_constants() {
    let names: Vec<&str> = vec![
        Person::TYPE,
        Team::TYPE,
        Role::TYPE,
        Goal::TYPE,
        Source::TYPE,
        Document::TYPE,
        Interview::TYPE,
        Question::TYPE,
        Answer::TYPE,
        Claim::TYPE,
        Conflict::TYPE,
        Scope::TYPE,
        Pack::TYPE,
        Skill::TYPE,
    ];
    // The spec text says 15, but only 14 node structs are defined (Resolution has no id and is
    // nested in Conflict). See crates/kernel/AGENTS.md.
    assert_eq!(KERNEL_TYPES.len(), 14);
    assert_eq!(KERNEL_TYPES, names.as_slice());
    assert_eq!(KERNEL_TYPES.iter().collect::<HashSet<_>>().len(), 14);

    assert_eq!(KERNEL_EDGES.len(), 13);
    assert_eq!(KERNEL_EDGES.iter().collect::<HashSet<_>>().len(), 13);
    for e in KERNEL_EDGES {
        assert_eq!(*e, e.to_lowercase());
    }
    assert_eq!(ASSERTED_BY, "asserted_by");
    assert_eq!(REPORTS_TO, "reports_to");
    assert_eq!(IN_SCOPE, "in_scope");
    for e in [
        ASSERTED_BY,
        DERIVED_FROM,
        ABOUT,
        SUPPORTS,
        CONTRADICTS,
        SUPERSEDES,
        SPAWNED_BY,
        SERVES_GOAL,
        OWNED_BY,
        IN_SCOPE,
        MEMBER_OF,
        HAS_ROLE,
        REPORTS_TO,
    ] {
        assert!(KERNEL_EDGES.contains(&e));
    }
}
