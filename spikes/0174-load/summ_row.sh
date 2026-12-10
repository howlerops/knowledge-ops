#!/bin/bash
# Spike 0174: the small per-row files of one live or held row, copied to scripts/load/results/0174/ (analysis JSON of live174.py, repin174.py, refresh174.py, the level record, queue, acct lines).
N=$1
R=/var/tmp/ko-load174/res
OUT=/home/user/knowledge-ops/scripts/load/results/0174
cd /home/user/knowledge-ops/scripts/load
mkdir -p $OUT
for f in $N.jsonl $N.queue.txt $N.behind.json $N.m0 $N.commits.txt $N.xacts.txt stub-$N.txt acct-$N.jsonl.refresh; do
  [ -f $R/$f ] && cp $R/$f $OUT/ || [ -f /var/tmp/ko-load174/$f ] && cp /var/tmp/ko-load174/$f $OUT/
done
python3 -I live174.py $R $N --json > $OUT/$N.analysis.json 2>/dev/null
python3 -I repin174.py $R $N --json > $OUT/$N.repin.json 2>/dev/null
python3 -I refresh174.py $R $N --json > $OUT/$N.refresh.json 2>/dev/null
python3 -I race174.py $R $N --json > $OUT/$N.race.json 2>/dev/null
gzip -c $R/acct-$N.jsonl.repin > $OUT/acct-$N.jsonl.repin.gz 2>/dev/null
case $N in s*|l30*) gzip -c $R/acct-$N.jsonl > $OUT/acct-$N.jsonl.gz 2>/dev/null ;; esac
