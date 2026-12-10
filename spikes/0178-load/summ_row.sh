#!/bin/bash
# Spike 0177: the small per-row files of one live or held row, copied to scripts/load/results/0178/ (analysis JSON of live178.py, repin178.py, refresh178.py, the level record, queue, acct lines).
N=$1
R=/var/tmp/ko-load178/res
OUT=/home/user/knowledge-ops/scripts/load/results/0178
cd /home/user/knowledge-ops/scripts/load
mkdir -p $OUT
for f in $N.queue.txt $N.behind.json $N.m0 $N.commits.txt $N.xacts.txt acct-$N.jsonl.refresh; do
  [ -f $R/$f ] && cp $R/$f $OUT/ || [ -f /var/tmp/ko-load178/$f ] && cp /var/tmp/ko-load178/$f $OUT/
done
grep -v '"event": "seed_progress"' $R/$N.jsonl | cut -c1-60000 > $OUT/$N.jsonl 2>/dev/null
gzip -c /var/tmp/ko-load178/stub-$N.txt > $OUT/stub-$N.txt.gz 2>/dev/null
python3 -I limiter178.py $R $N > $OUT/$N.limiter.json 2>/dev/null
python3 -I live178.py $R $N --json > $OUT/$N.analysis.json 2>/dev/null
python3 -I repin178.py $R $N --json > $OUT/$N.repin.json 2>/dev/null
python3 -I refresh178.py $R $N --json > $OUT/$N.refresh.json 2>/dev/null
python3 -I clock178.py $R $N > $OUT/$N.clock.json 2>/dev/null
python3 -I refresh2_178.py $R $N --json > $OUT/$N.refresh2.json 2>/dev/null
python3 -I lanekinds178.py $R $N > $OUT/$N.lane.json 2>/dev/null
python3 -I race178.py $R $N --json > $OUT/$N.race.json 2>/dev/null
gzip -c $R/acct-$N.jsonl.repin > $OUT/acct-$N.jsonl.repin.gz 2>/dev/null

