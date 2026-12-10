#!/bin/bash
# Spike 0177: seeds the 10,000-record tenant (8 chat writers, one lane, default poll 1 s) with the accounting binary (KO_ACCT_FILE not set: accounting off), then snapshots it as tag "new".
set -eu
REPO=/home/user/knowledge-ops
R=/var/tmp/ko-load190
export KO_LOAD_NO_PROBE= KO_LOAD_PAUSE_FILE=$R/pause KO_LOAD_API_PORT=39921 KO_LOAD_API2_PORT=39922 KO_LOAD_STUB_PORT=39920 KO_LOAD_PG_DB=ko_w190 KO_LOAD_ROOT=$R KO_LOAD_BIN=$R/${BIN:-ko-server-acct}
cd $REPO/scripts/load
python3 -I plans190.py seed ${N:-3000} ${BUDGET:-1500}
python3 -I run_matrix.py --plan plan_seed190.json --out $R/res/seed.jsonl > $R/seed.out 2>&1
$REPO/spikes/0190-load/dbsnap.sh snapshot new
