#!/bin/bash
# Spike 0153: run_rows.sh with the 0151 pg_activity sampler (every 0.3 s) running for the whole of each row. The sample file is summarised by waits.py
#   sampler_wrap.sh "1 4" ALREADY SUFFIX PLAN
REPO=/home/user/knowledge-ops
for L in $1; do
  STOP=/var/tmp/ko-load153/sampler.stop; OUT=/var/tmp/ko-load153/pgact-L$L$3.txt
  rm -f $STOP $OUT
  ( sleep 25; $REPO/scripts/load/sampler151.sh $OUT $STOP ko_w153 55432 ) &
  SP=$!
  $REPO/spikes/0153-worker-lanes/run_rows.sh "$L" $2 $3 ${4:-run}
  touch $STOP; sleep 1; wait $SP 2>/dev/null
  gzip -f $OUT
  cp $OUT.gz $REPO/scripts/load/results/0153-logs/pgact-L$L$3.txt.gz
done
