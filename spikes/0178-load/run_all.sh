#!/bin/bash
# Spike 0177: the held-backlog rows, one after the other, each from the restored tenant (seed tag "new"), accounting binary, the server's default pack delay (30 s).
#   run_all.sh "d30a d30b ..."      names:
#   d30a, d30b:   150 captures a writer (1,200 saves) + 30 pairs (60 saves) = 1,260 saves, latency 0
#   l30a, l30b:   the same with the stub at 0.2 s a model call from the start of the level
#   hlog30:       40 captures a writer + 10 pairs, probe off, with log_min_duration_statement = 0 on the harness database (statements per job)
R=/var/tmp/ko-load178
HERE=$(dirname "$0")
BIN=${BIN:-ko-server-acct3}
for N in $1; do
  rm -f $R/res/acct-$N.jsonl $R/res/acct-$N.jsonl.fresh $R/res/acct-$N.jsonl.refresh $R/res/acct-$N.jsonl.repin
  E30="\"KO_ACCT_FILE\":\"$R/res/acct-$N.jsonl\""
  case $N in
    hlog30*) NOPROBE=1 PGLOG=1 $HERE/run_row.sh held $N $BIN new 40 10 0 "{$E30}" ;;
    d30*) $HERE/run_row.sh held $N $BIN new 150 30 0 "{$E30}" ;;
    l30*) $HERE/run_row.sh held $N $BIN new 150 30 0.2 "{$E30}" ;;
  esac
done
