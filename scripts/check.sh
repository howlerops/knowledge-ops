#!/usr/bin/env bash
# The single verification command. Runs fully offline after dependencies are fetched.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
python3 scripts/check_deps.py
python3 scripts/adlc doctor
python3 scripts/adlc ledger --check
python3 -m unittest discover -s scripts/tests
python3 evals/run.py --self-test
sh deploy/docker/test_healthcheck.sh
python3 evals/compare.py --check
