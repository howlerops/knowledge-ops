#!/usr/bin/env bash
# Offline checks for the dev-request workflow and its scripts. No network, no GitHub, no
# model, no secrets. Needs git (SHA-256 object format) and python3.
#
# usage: scripts/dev/test.sh
set -euo pipefail
cd "$(dirname "$0")/../.."

for f in scripts/dev/*.sh; do
  bash -n "$f"
done
echo "bash -n: ok"
if command -v shellcheck >/dev/null 2>&1; then
  shellcheck -x scripts/dev/*.sh
  echo "shellcheck: ok"
else
  echo "shellcheck: not installed, skipped"
fi
python3 -m py_compile scripts/dev/*.py
find scripts/dev -name __pycache__ -type d -prune -exec rm -rf {} + 2>/dev/null || true
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s scripts/dev/tests -t scripts/dev -v 2>&1 | tail -n "${KO_TEST_TAIL:-400}"
