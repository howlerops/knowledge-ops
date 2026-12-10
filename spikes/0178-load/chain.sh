#!/bin/bash
# Spike 0178: the rows one after the other, alternating binaries; a row whose $R/done/NAME exists is skipped (rerun after a container restart).
#   chain.sh "held:old:1 held:new:1 live:old:1 ..."   kind:binary:n   binary = old | new | newNOxxx (a single-revert build, binary file ko-server-newNOxxx)
HERE=$(dirname "$0")
R=/var/tmp/ko-load178
mkdir -p $R/done
for SPEC in $1; do
  IFS=: read KIND B N <<< "$SPEC"
  NAME=${KIND}_${B}_$N
  [ -f $R/done/$NAME ] && { echo "== $NAME already done"; continue; }
  pg_isready -h 127.0.0.1 -p 55432 -q || { echo "postgres is down"; exit 3; }
  echo "== $NAME $(date +%T) load $(cut -d' ' -f1-3 /proc/loadavg)"
  case $KIND in
    held) BIN=ko-server-$B $HERE/run_all.sh "d30$NAME" > $R/$NAME.out 2>&1; RN=d30$NAME ;;
    live) BINNAME=ko-server-$B KO_LOAD_LATENCY_LIVE=0 KO_TAIL_S=50 KO_MIX_SECS=120 $HERE/run_live.sh rate $NAME 10 "" > $R/$NAME.out 2>&1; RN=$NAME ;;
  esac
  if grep -q '"event": "level"' $R/res/$RN.jsonl 2>/dev/null; then
    KO_LOAD_LATENCY_LIVE=0 $HERE/summ_row.sh $RN > /dev/null 2>&1
    touch $R/done/$NAME
    echo "== $NAME done $(date +%T)"
  else
    echo "== $NAME FAILED $(date +%T)"
  fi
done
echo "batch finished $(date +%T)"
