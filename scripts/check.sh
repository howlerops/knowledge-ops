#!/usr/bin/env bash
# The single verification command. Runs fully offline after dependencies are fetched.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
python3 scripts/check_deps.py
