#![allow(clippy::unwrap_used)]

use ko_kernel::{BranchName, KernelError};

#[test]
fn branch_name_validation() {
    for ok in [
        "main",
        "a",
        "feature/x",
        "ontology/v1.2_a-b",
        "A.B",
        &"a".repeat(128),
    ] {
        assert_eq!(BranchName::new(ok).unwrap().as_str(), ok);
    }
    for bad in [
        "",
        "/a",
        "a/",
        "a..b",
        "a//b",
        "a b",
        "a:b",
        "a~b",
        "é",
        &"a".repeat(129),
    ] {
        assert_eq!(
            BranchName::new(bad),
            Err(KernelError::InvalidBranchName(bad.to_owned())),
            "{bad:?}"
        );
    }
    assert!(BranchName::main().is_main());
    assert_eq!(BranchName::main().as_str(), "main");
    assert!(!BranchName::new("dev").unwrap().is_main());
    assert!(serde_json::from_str::<BranchName>("\"a..b\"").is_err());
}
