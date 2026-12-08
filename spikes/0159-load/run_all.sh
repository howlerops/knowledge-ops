#!/bin/bash
# Spike 0159: the held-backlog rows, one after the other, each from the restored tenant (seed tag "new" = the tenant after the migration), accounting binary.
#   run_all.sh "h1 h2 hlog lat"
#   h1, h2: 150 captures a writer (1,200 saves) + 30 pairs (60 saves) = 1,260 saves, as in 0153 and 0154 (accounting on)
#   hlog:   40 captures a writer + 10 pairs, with log_min_duration_statement = 0 on the harness database (the statements and parameters for the repeat count)
#   lat:    as h1 with the stub at 0.2 s a model call from the start of the level (the captures made before the release are slower too)
R=/var/tmp/ko-load159
HERE=$(dirname "$0")
BIN=${BIN:-ko-server-acct}
for N in $1; do
  rm -f $R/res/acct-$N.jsonl
  E="{\"KO_ACCT_FILE\":\"$R/res/acct-$N.jsonl\"}"
  case $N in
    hlog*) PGLOG=1 $HERE/run_row.sh held $N $BIN new 40 10 0 "$E" ;;
    lat*)  $HERE/run_row.sh held $N $BIN new 150 30 0.2 "$E" ;;
    *)     $HERE/run_row.sh held $N $BIN new 150 30 0 "$E" ;;
  esac
done
