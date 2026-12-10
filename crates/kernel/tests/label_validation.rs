#![allow(clippy::unwrap_used)]

use ko_kernel::{KernelError, Label, LabelSet};

#[test]
fn label_validation() {
    for ok in ["a", "pii", "hr:comp", "a_b-c9", &"a".repeat(64)] {
        assert_eq!(Label::new(ok).unwrap().as_str(), ok);
    }
    for bad in [
        "",
        "1abc",
        "_a",
        "-a",
        ":a",
        "Abc",
        "a b",
        "a.b",
        "é",
        &"a".repeat(65),
    ] {
        assert_eq!(
            Label::new(bad),
            Err(KernelError::InvalidLabel(bad.to_owned())),
            "{bad:?}"
        );
    }
}

#[test]
fn label_deserialize_validates() {
    assert!(serde_json::from_str::<Label>("\"ok\"").is_ok());
    assert!(serde_json::from_str::<Label>("\"Bad\"").is_err());
}

#[test]
fn labelset_ops_and_key() {
    let l = |s: &str| Label::new(s).unwrap();
    let empty = LabelSet::empty();
    assert!(empty.is_empty());
    assert_eq!(empty.key(), "");

    let mut a = LabelSet::from_labels([l("pii"), l("hr")]);
    assert_eq!(a.key(), "hr,pii");
    assert!(a.contains(&l("hr")));
    assert!(!a.contains(&l("legal")));
    a.insert(l("legal"));
    assert_eq!(a.key(), "hr,legal,pii");
    assert_eq!(a.iter().count(), 3);

    let b = LabelSet::from_labels([l("hr"), l("finance")]);
    let u = a.union(&b);
    assert_eq!(u.key(), "finance,hr,legal,pii");
    assert!(a.is_subset(&u) && b.is_subset(&u));
    assert!(!u.is_subset(&a));
    assert!(empty.is_subset(&a));

    // Insertion order does not affect key or equality.
    let c = LabelSet::from_labels([l("pii"), l("hr"), l("legal")]);
    assert_eq!(a, c);
    assert_eq!(
        serde_json::to_string(&c).unwrap(),
        "[\"hr\",\"legal\",\"pii\"]"
    );
}
