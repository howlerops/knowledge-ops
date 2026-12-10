#![allow(clippy::unwrap_used)]
//! Spec 0179: every worker the API builds for the running server has the pass clock (spec 0170),
//! so a pack refresh that falls due during a request's drain is leased before the rest of the
//! queue. The clock is real monotonic time, so a router test would need a wall-clock sleep;
//! instead this checks the source: `routes::server_worker` is the only place `src` builds a
//! `Worker`, and it adds the clock.
use std::fs;
use std::path::{Path, PathBuf};

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Lines of code: comments (`//`, `///`, `//!`) left out.
fn code_lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .map(str::to_owned)
        .collect()
}

#[test]
fn src_builds_workers_only_through_server_worker() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&src, &mut files);
    let mut sites = Vec::new();
    for file in &files {
        for line in code_lines(file) {
            if line.contains("Worker::new(") {
                sites.push(format!("{}: {}", file.display(), line.trim()));
            }
        }
    }
    assert_eq!(
        sites.len(),
        1,
        "build workers with routes::server_worker, not Worker::new: {sites:#?}"
    );
    assert!(
        sites[0].contains("routes.rs"),
        "the one constructor lives in routes.rs: {sites:?}"
    );
}

#[test]
fn server_worker_has_the_pass_clock() {
    let routes = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/routes.rs");
    let code = code_lines(&routes).join("\n");
    let start = code
        .find("fn server_worker(")
        .expect("routes.rs has server_worker");
    let body = &code[start..];
    let body = &body[..body.find("\n}").unwrap()];
    assert!(
        body.contains("with_pass_clock(ko_worker::monotonic_clock())"),
        "server_worker must add the pass clock: {body}"
    );
}

#[test]
fn every_server_drain_uses_server_worker() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for (file, at_least) in [("routes.rs", 2), ("config.rs", 1), ("serve.rs", 3)] {
        let n = code_lines(&src.join(file))
            .iter()
            .filter(|l| l.contains("server_worker("))
            .count();
        assert!(
            n >= at_least,
            "{file} uses server_worker {n} times, want {at_least}"
        );
    }
}
