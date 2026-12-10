#!/bin/bash
# Spike 0171: live rows one after the other: batch.sh "r15:15 r25:25 ..." (name:rate). The writers' tail wait (KO_TAIL_S, 90 s after the load) is on.
HERE=$(dirname "$0")
for NR in $1; do
  N=${NR%%:*}; RATE=${NR##*:}
  echo "== $N $RATE $(date +%T)"
  KO_TAIL_S=90 $HERE/run_live.sh rate $N $RATE > /var/tmp/ko-load171/$N.out 2>&1
  echo "== $N done $(date +%T) exit $?"
done
echo "batch finished"
