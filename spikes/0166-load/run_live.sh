#!/bin/bash
# Spike 0166: the live rows, each from the restored tenant (seed tag "new").
#   run_live.sh "reads chat8 save8 askdelay"        the stock HEAD binary (no patch), default delay (30 s), default poll (5 s)
#   run_live.sh keepup GAP                          8 save-only writers, each waits GAP seconds after a save, 60 s; the accounting binary with KO_ACCT_FILE (pack-freshness events), no pause file
R=/var/tmp/ko-load166
HERE=$(dirname "$0")
if [ "$1" = keepup ]; then
  rm -f $R/res/acct-live-keepup.jsonl $R/res/acct-live-keepup.jsonl.fresh
  KO_LOAD_SAVE_GAP=$2 $HERE/run_row.sh live live-keepup ${BIN:-ko-server-acct} new keepup "{\"KO_ACCT_FILE\":\"$R/res/acct-live-keepup.jsonl\"}"
  exit
fi
for N in $1; do
  $HERE/run_row.sh live live-$N ${BIN:-ko-server-stock} new $N
done
