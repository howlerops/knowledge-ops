#!/bin/bash
# Spike 0177: waits for the first batch, then the limiter rows, the refresh rows, the held rows and the migrate rows. Rows already done are skipped (run again after a restart).
HERE=$(dirname "$0")
R=/var/tmp/ko-load177
while pgrep -f "run_study.sh mx" > /dev/null; do sleep 5; done
$HERE/run_study.sh "mx75:mixed:7.5:0 mx10:mixed:10:0 mx15:mixed:15:0 my2:mixed:2:0.2 my375:mixed:3.75:0.2 my5:mixed:5:0.2 my75:mixed:7.5:0.2"
$HERE/run_study.sh "q8_75:saveask:7.5:0.2:8 q8_10:saveask:10:0.2:8 q8_15:saveask:15:0.2:8 q16_75:saveask:7.5:0.2:16 q16_10:saveask:10:0.2:16 q16_15:saveask:15:0.2:16 q32_75:saveask:7.5:0.2:32 q32_10:saveask:10:0.2:32 q32_15:saveask:15:0.2:32"
$HERE/run_study.sh "r5a:rate:5:0.2 r75a:rate:7.5:0.2 r5b:rate:5:0.2 r75b:rate:7.5:0.2"
for N in d30a d30b d30c; do
  [ -f $R/done/$N ] && continue
  $HERE/run_all.sh $N > $R/$N.out 2>&1
  if grep -q '"event": "level"' $R/res/$N.jsonl 2>/dev/null; then $HERE/summ_row.sh $N > /dev/null 2>&1; touch $R/done/$N; fi
done
$HERE/run_study.sh "mig1:migrate:0:0 mig0:migrate_idle:0:0"
echo "chain finished $(date +%T)"
