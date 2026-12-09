#!/usr/bin/env python3
"""Spike 0177 step 3: the one-line fix that was measured (local, temporary). The three drains that the server starts for a write request (`settle`, `spawn_worker` in crates/api/src/routes.rs)
and for a reindex (crates/api/src/config.rs) are built without the pass clock that spec 0170 gave the background drains, so each leases a long queue at the `now` it started with.
Run from the repository root: python3 -I spikes/0177-load/fix.py   (restored with `git checkout -- crates`)."""
import os
import sys

ROOT = os.getcwd()


def edit(path, old, new, count):
    p = os.path.join(ROOT, path)
    s = open(p).read()
    if s.count(old) != count:
        sys.exit(f"{path}: expected {count} of {old!r}, found {s.count(old)}")
    open(p, "w").write(s.replace(old, new))


edit("crates/api/src/routes.rs", """            ko_worker::Worker::new(runtime)
                .run_until_idle(Utc::now())""", """            ko_worker::Worker::new(runtime)
                .with_pass_clock(ko_worker::monotonic_clock())
                .run_until_idle(Utc::now())""", 2)
edit("crates/api/src/config.rs", """    ko_worker::Worker::new(runtime.clone())
        .run_until_idle(chrono::Utc::now())""", """    ko_worker::Worker::new(runtime.clone())
        .with_pass_clock(ko_worker::monotonic_clock())
        .run_until_idle(chrono::Utc::now())""", 1)
print("fix applied")
