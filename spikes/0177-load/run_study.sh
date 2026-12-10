#!/bin/bash
# Spike 0177: the rows one after the other, each skipped when $R/done/NAME exists (the container restarted twice during the work: restart Postgres and run this again).
#   run_study.sh "name:kind:rate:latency[:limiter] ..."    kind = rate (8 save-only writers, 120 s) | mixed (8 chat writers + 8 ask clients, 120 s) | saveask (8 save-only writers + 2 ask clients)
# After each row its small files go to scripts/load/results/0177/ (summ_row.sh) and $R/done/NAME is written. Held rows (d30*, l30*) go through run_all.sh.
HERE=$(dirname "$0")
R=/var/tmp/ko-load177
mkdir -p $R/done
while [ -f $R/hold ] && [ -z "$NOHOLD" ]; do sleep 5; done   # a file $R/hold stops a batch from starting (a build or a diagnostic run is using the machine)
for SPEC in $1; do
  IFS=: read N KIND RATE LAT LIM <<< "$SPEC"
  [ -f $R/done/$N ] && { echo "== $N already done"; continue; }
  pg_isready -h 127.0.0.1 -p 55432 -q || { echo "postgres is down"; exit 3; }
  TAIL=50; [ "$KIND" = mixed ] && TAIL=40
  EXTRA=""; [ -n "$LIM" ] && EXTRA="\"KO_MODEL_MAX_CONCURRENCY\":\"$LIM\""
  echo "== $N $KIND $RATE lat=$LAT lim=${LIM:-default} $(date +%T)"
  KO_LOAD_LATENCY_LIVE=$LAT KO_TAIL_S=$TAIL KO_MIX_SECS=${MIXSECS:-120} $HERE/run_live.sh $KIND $N $RATE "$EXTRA" > $R/$N.out 2>&1
  if grep -q '"event": "level"' $R/res/$N.jsonl 2>/dev/null; then
    KO_LOAD_LATENCY_LIVE=$LAT $HERE/summ_row.sh $N > /dev/null 2>&1
    touch $R/done/$N
    echo "== $N done $(date +%T)"
  else
    echo "== $N FAILED $(date +%T)"
  fi
done
echo "study batch finished $(date +%T)"
