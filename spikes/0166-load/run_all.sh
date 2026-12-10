#!/bin/bash
# Spike 0166: the held-backlog rows, one after the other, each from the restored tenant (seed tag "new"), accounting binary.
#   run_all.sh "d30a d30b ..."      names:
#   d30a, d30b:   150 captures a writer (1,200 saves) + 30 pairs (60 saves) = 1,260 saves, latency 0, the server's default delay (30 s)
#   l30a, l30b:   the same with the stub at 0.2 s a model call from the start of the level
#   d0a, l0a:     the same with KO_PACK_REFRESH_DELAY_SECS=0 (packs rebuilt inside the save's job), latency 0 and 0.2 s
#   hlog30, hlog0: 40 captures a writer + 10 pairs, probe off, with log_min_duration_statement = 0 on the harness database (statements per group), delay 30 and 0
R=/var/tmp/ko-load166
HERE=$(dirname "$0")
BIN=${BIN:-ko-server-acct}
for N in $1; do
  rm -f $R/res/acct-$N.jsonl $R/res/acct-$N.jsonl.fresh
  E30="\"KO_ACCT_FILE\":\"$R/res/acct-$N.jsonl\""
  E0="$E30,\"KO_PACK_REFRESH_DELAY_SECS\":\"0\""
  case $N in
    hlog30*) NOPROBE=1 PGLOG=1 $HERE/run_row.sh held $N $BIN new 40 10 0 "{$E30}" ;;
    hlog0*)  NOPROBE=1 PGLOG=1 $HERE/run_row.sh held $N $BIN new 40 10 0 "{$E0}" ;;
    d30*) $HERE/run_row.sh held $N $BIN new 150 30 0 "{$E30}" ;;
    l30*) $HERE/run_row.sh held $N $BIN new 150 30 0.2 "{$E30}" ;;
    d0*)  $HERE/run_row.sh held $N $BIN new 150 30 0 "{$E0}" ;;
    l0*)  $HERE/run_row.sh held $N $BIN new 150 30 0.2 "{$E0}" ;;
  esac
done
