#!/usr/bin/env bash
# Run the whole-repo check on the patched tree and record the result. Always exits 0 when it
# could record one: a failing check still gets a draft pull request, marked as failing.
#
# usage: scripts/dev/run_check.sh OUT_DIR       (run from the repository root)
# Writes OUT_DIR/outcome.txt (passed|failed) and OUT_DIR/tail.txt (end of the log).
# KO_DEV_CHECK_CMD replaces ./scripts/check.sh (used by the offline tests only).
set -uo pipefail
out_dir="${1:?usage: run_check.sh OUT_DIR}"
mkdir -p "$out_dir"
cmd="${KO_DEV_CHECK_CMD:-./scripts/check.sh}"
if bash -c "$cmd" >"$out_dir/check.log" 2>&1; then
  echo passed >"$out_dir/outcome.txt"
else
  echo failed >"$out_dir/outcome.txt"
fi
tail -n 60 "$out_dir/check.log" >"$out_dir/tail.txt"
cat "$out_dir/tail.txt"
echo "check: $(cat "$out_dir/outcome.txt")"
