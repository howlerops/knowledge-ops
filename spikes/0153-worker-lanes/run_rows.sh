#!/bin/bash
# Spike 0153: the lane rows, one after the other, each from the same restored 10,000-record tenant.
#   run_rows.sh "1 2 4 8" ALREADY SUFFIX [PLAN]     PLAN is `row` (first pass: the chat burst only) or `run` (chat burst, then a save-only burst)
# Ports 39900-39999, database ko_w153 (template ko_w153_seed), scratch /var/tmp/ko-load153. Results: scripts/load/results/0153-<plan>-L<n><SUFFIX>.jsonl,
# the server log gzipped in results/0153-logs/.
set -u
REPO=/home/user/knowledge-ops
export KO_LOAD_PAUSE_FILE=/var/tmp/ko-load153/pause KO_LOAD_API_PORT=39911 KO_LOAD_API2_PORT=39912 KO_LOAD_STUB_PORT=39910 KO_LOAD_PG_DB=ko_w153 KO_LOAD_ROOT=/var/tmp/ko-load153 KO_LOAD_BIN=/var/tmp/ko-load153/ko-server
PLAN=${4:-run}
cd $REPO/scripts/load
mkdir -p results/0153-logs
for L in $1; do
  $REPO/spikes/0153-worker-lanes/restore.sh restore || exit 1
  rm -f /var/tmp/ko-load153/logs/S1.server.log
  python3 -I plans153.py $PLAN $L $2 || exit 1
  echo "== $PLAN lanes $L$3 start $(date +%T)"
  python3 -I run_matrix.py --plan plan_${PLAN}153_L$L.json --out results/0153-$PLAN-L$L$3.jsonl > /var/tmp/ko-load153/$PLAN$L$3.out 2>&1
  echo "== $PLAN lanes $L$3 end $(date +%T)"
  gzip -c /var/tmp/ko-load153/logs/S1.server.log > results/0153-logs/$PLAN-L$L$3.server.log.gz
done
