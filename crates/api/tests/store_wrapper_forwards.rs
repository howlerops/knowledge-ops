//! The server's store wrapper forwards every `Store` method (spec 0134).
//!
//! `Store` has methods with a default body (`nodes_by_prop` filters a whole-type listing in
//! memory). A wrapper that leaves one out still compiles and still answers correctly, but the
//! inner store's own implementation (an index, on Postgres) is never reached: load run 0133
//! measured exactly that. The wrapper holds a concrete `PgStore`, so a counting store cannot be
//! put under it; this test reads the two sources instead and fails when the trait has a method
//! the wrapper does not name.

use std::collections::BTreeSet;
use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Names of the `fn`s declared at one level of indentation inside the block that starts at the
/// first line beginning with `start` and ends at the next line that is just `}`.
fn methods(source: &str, start: &str) -> BTreeSet<String> {
    let mut inside = false;
    let mut found = BTreeSet::new();
    for line in source.lines() {
        if !inside {
            inside = line.starts_with(start);
            continue;
        }
        if line == "}" {
            break;
        }
        let Some(rest) = line.strip_prefix("    ") else {
            continue;
        };
        let rest = rest.strip_prefix("async ").unwrap_or(rest);
        if let Some(sig) = rest.strip_prefix("fn ") {
            let name: String = sig
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            found.insert(name);
        }
    }
    assert!(inside, "no block starting with `{start}`");
    found
}

#[test]
fn the_scrubbing_store_forwards_every_store_method() {
    let declared = methods(&read("../store/src/store.rs"), "pub trait Store");
    let forwarded = methods(&read("src/main.rs"), "impl Store for ScrubbingStore");
    // The parser sees the trait: these are known to be there.
    for known in [
        "get_node",
        "nodes_by_type",
        "nodes_by_prop",
        "purge_history",
    ] {
        assert!(declared.contains(known), "`{known}` not found in the trait");
    }
    let missing: Vec<&String> = declared.difference(&forwarded).collect();
    assert!(
        missing.is_empty(),
        "ScrubbingStore leaves these to the trait default: {missing:?}"
    );
}

#[test]
fn the_check_fails_on_a_wrapper_that_leaves_a_method_out() {
    let wrapper = "impl Store for W {\n    async fn get_node(&self) {}\n    fn other() {}\n}\n";
    let got = methods(wrapper, "impl Store for W");
    assert_eq!(
        got.into_iter().collect::<Vec<_>>(),
        vec!["get_node".to_owned(), "other".to_owned()]
    );
    let declared = methods(&read("../store/src/store.rs"), "pub trait Store");
    assert!(declared.iter().any(|m| m == "nodes_by_prop"));
    assert!(!methods(wrapper, "impl Store for W").contains("nodes_by_prop"));
}
