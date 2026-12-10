#!/bin/bash
# Spike 0181: the rows one after the other, old and new alternating; a row whose $R/done/NAME exists is skipped (run again after a container restart).
#   chain.sh "NAME:KIND:RATE:LAT:BIN[:LIM[:ERASE]] ..."
#     KIND  rate  8 save-only writers paced at RATE saves a second in all, 120 s (stub at LAT seconds a model call after the captures are made), tail 75 s
#           mixed 8 chat writers (save + Remember) paced at RATE in all beside 8 ask clients, 120 s, tail 75 s
#           held  the held backlog: 1,260 saves (150 captures a writer, 30 pairs) with the worker paused, then let go; LAT = the stub's latency from the start of the level
#     BIN   old | new  (ko-server-old, ko-server-new under $R)
#     LIM   KO_MODEL_MAX_CONCURRENCY (blank = server default 8)
#     ERASE seconds into the window at which one writer's person is erased (POST /v1/people/{id}/erase)
HERE=$(dirname "$0")
R=/var/tmp/ko-load181
mkdir -p $R/done
for SPEC in $1; do
  IFS=: read N KIND RATE LAT B LIM ERASE <<< "$SPEC"
  [ -f $R/done/$N ] && { echo "== $N already done"; continue; }
  while [ -f $R/hold ]; do sleep 5; done
  pg_isready -h 127.0.0.1 -p 55432 -q || { echo "postgres is down"; exit 3; }
  EXTRA=""; [ -n "$LIM" ] && EXTRA="\"KO_MODEL_MAX_CONCURRENCY\":\"$LIM\""
  echo "== $N $KIND rate=$RATE lat=$LAT bin=$B lim=${LIM:-default} erase=${ERASE:-none} $(date +%T) load $(cut -d' ' -f1-3 /proc/loadavg)"
  case $KIND in
    held) rm -f $R/res/acct-$N.jsonl*; BIN=ko-server-$B KO_LOAD_LATENCY_LIVE=$LAT $HERE/run_row.sh held $N ko-server-$B new 150 30 $LAT "{\"KO_ACCT_FILE\":\"$R/res/acct-$N.jsonl\"${EXTRA:+,$EXTRA}}" > $R/$N.out 2>&1 ;;
    *) KO_VERIFY=1 KO_LOAD_ERASE_AT=$ERASE KO_LOAD_LATENCY_LIVE=$LAT KO_TAIL_S=75 KO_MIX_SECS=120 BINNAME=ko-server-$B $HERE/run_live.sh $KIND $N $RATE "$EXTRA" > $R/$N.out 2>&1 ;;
  esac
  if grep -q '"event": "level"' $R/res/$N.jsonl 2>/dev/null; then
    if [ -n "$ERASE" ]; then python3 -I /home/user/knowledge-ops/scripts/load/erasecheck181.py ko_w181 $R/res/$N.jsonl > $R/res/$N.erasecheck.json 2>&1; fi
    python3 -I /home/user/knowledge-ops/scripts/load/check181.py ko_w181 $R/res/$N.jsonl > $R/res/$N.check.json 2>&1
    KO_LOAD_LATENCY_LIVE=$LAT $HERE/summ_row.sh $N > /dev/null 2>&1
    touch $R/done/$N
    echo "== $N done $(date +%T)"
  else
    echo "== $N FAILED $(date +%T)"
  fi
done
echo "batch finished $(date +%T)"
