#!/bin/bash
# Spike 0177: seeds the 10,000-record tenant (8 chat writers, one lane, default poll 1 s) with the accounting binary (KO_ACCT_FILE not set: accounting off), then snapshots it as tag "new".
set -eu
REPO=/home/user/knowledge-ops
R=/var/tmp/ko-load192
export KO_LOAD_NO_PROBE= KO_LOAD_PAUSE_FILE=$R/pause KO_LOAD_API_PORT=39931 KO_LOAD_API2_PORT=39932 KO_LOAD_STUB_PORT=39930 KO_LOAD_PG_DB=ko_w192 KO_LOAD_ROOT=$R KO_LOAD_BIN=$R/${BIN:-ko-server-acct}
cd $REPO/scripts/load
python3 -I plans192.py seed 10000 ${BUDGET:-1500}
python3 -I run_matrix.py --plan plan_seed192.json --out $R/res/seed.jsonl > $R/seed.out 2>&1
$REPO/spikes/0192-load/dbsnap.sh snapshot new
