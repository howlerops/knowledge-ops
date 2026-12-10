#!/bin/bash
# Spike 0177: rows one after the other: batch.sh "z7:7.5:0 s2:2:0.2 m7:7.5:0:mixed ..." (name:rate:model latency[:mixed]). The tail wait (KO_TAIL_S, default 50 s after the load) is on.
# After each row its small result files are written to scripts/load/results/0177/ at once (summ_row.sh).
HERE=$(dirname "$0")
R=/var/tmp/ko-load177
for NR in $1; do
  IFS=: read N RATE LAT KIND <<< "$NR"
  KIND=${KIND:-rate}
  echo "== $N $RATE lat=$LAT $KIND $(date +%T)"
  KO_LOAD_LATENCY_LIVE=$LAT KO_TAIL_S=${KO_TAIL_S:-50} $HERE/run_live.sh $KIND $N $RATE > $R/$N.out 2>&1
  echo "== $N done $(date +%T) exit $?"
  $HERE/summ_row.sh $N > /dev/null 2>&1
done
echo "batch finished $(date +%T)"
