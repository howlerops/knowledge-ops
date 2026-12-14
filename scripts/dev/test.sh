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
workflows=(.github/workflows/dev-request.yml .github/workflows/dev-request-closed.yml)
if command -v actionlint >/dev/null 2>&1; then
  actionlint "${workflows[@]}"
  echo "actionlint: ok"
else
  echo "actionlint: not installed, skipped"
fi
if python3 -c 'import yaml' >/dev/null 2>&1; then
  python3 - .github/workflows/*.yml <<'PY'
import sys, yaml
for path in sys.argv[1:]:
    with open(path, encoding="utf-8") as f:
        yaml.safe_load(f)
print("workflow YAML: ok (%d files)" % (len(sys.argv) - 1))
PY
else
  echo "workflow YAML: PyYAML not installed, skipped"
fi
if command -v node >/dev/null 2>&1; then
  node --check scripts/dev/preview.mjs
  echo "node --check: ok"
else
  echo "node: not installed, preview.mjs not checked"
fi
python3 -m py_compile scripts/dev/*.py
find scripts/dev -name __pycache__ -type d -prune -exec rm -rf {} + 2>/dev/null || true
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s scripts/dev/tests -t scripts/dev -v 2>&1 | tail -n "${KO_TEST_TAIL:-400}"
