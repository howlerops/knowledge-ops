#!/usr/bin/env bash
# The single verification command. Runs fully offline after dependencies are fetched.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
python3 scripts/check_deps.py
# The persistent backend is its own package with its own lock file; a change to a workspace
# crate's dependencies makes it stale and breaks the image build (--locked).
(cd backends/omnigraph && cargo metadata --locked --format-version 1 >/dev/null)
python3 scripts/adlc doctor
python3 scripts/adlc ledger --check
python3 -m unittest discover -s scripts/tests
python3 evals/run.py --self-test
sh deploy/docker/test_healthcheck.sh
bash scripts/check_fly.sh
python3 evals/compare.py --check
