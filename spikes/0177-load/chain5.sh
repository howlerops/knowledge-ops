#!/bin/bash
# Spike 0177: what follows the refresh rows (started by chain.sh, whose own later steps were taken over by this script): the rows q8_10 and q8_15 again (the first runs were beside a niced build),
# the fixed server at 7.5 a second and 0.2 s, the held backlog three times, the migrate row, the control row. Rows already done are skipped.
HERE=$(cd "$(dirname "$0")" && pwd)
R=/var/tmp/ko-load177
while pgrep -f "run_study.sh r5a" > /dev/null; do sleep 5; done
NOHOLD=1 $HERE/run_study.sh "q8_10:saveask:10:0.2:8 q8_15:saveask:15:0.2:8"
BINNAME=ko-server-fix NOHOLD=1 $HERE/run_study.sh "r75fix:rate:7.5:0.2"
for N in d30a d30b d30c; do
  [ -f $R/done/$N ] && continue
  $HERE/run_all.sh $N > $R/$N.out 2>&1
  if grep -q '"event": "level"' $R/res/$N.jsonl 2>/dev/null; then $HERE/summ_row.sh $N > /dev/null 2>&1; touch $R/done/$N; fi
done
NOHOLD=1 $HERE/run_study.sh "mig1:migrate:0:0"
MIXSECS=60 NOHOLD=1 $HERE/run_study.sh "mx75c:mixed:7.5:0"
NOHOLD=1 $HERE/run_study.sh "mig0:migrate_idle:0:0"
echo "chain5 finished $(date +%T)"
