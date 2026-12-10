#!/bin/bash
# Spike 0177: the live rows, each from the restored tenant (seed tag "new"), the accounting binary with KO_ACCT_FILE (pack-freshness events), server defaults (delay 30 s, poll 5 s).
#   run_live.sh rate NAME RATE      8 save-only writers, open-loop paced at RATE saves a second in all (KO_LOAD_SAVE_RATE), 120 s
#   run_live.sh saveask NAME RATE   spec 0177: 8 save-only writers paced at RATE beside ASK_N (2) ask clients, 120 s
#   run_live.sh mixed NAME RATE     8 chat writers (save and Remember) paced at RATE saves a second in all, beside 8 ask clients, 60 s
# Extra environment: PGLOG=1 (statement log for the row), NOPROBE=1.
R=/var/tmp/ko-load181
HERE=$(dirname "$0")
KIND=$1; NAME=$2; RATE=$3; EXTRA=${4:-}   # EXTRA: more server variables as JSON members, e.g. "\"KO_PACK_REFRESH_DELAY_SECS\":\"3600\""
rm -f $R/res/acct-$NAME.jsonl $R/res/acct-$NAME.jsonl.fresh $R/res/acct-$NAME.jsonl.refresh $R/res/acct-$NAME.jsonl.repin $R/res/$NAME.jsonl.acks.jsonl
case $KIND in
  rate)  export KO_LOAD_SAVE_RATE=$RATE KO_LOAD_PACE_N=8 ;;
  saveask) export KO_LOAD_SAVE_RATE=$RATE KO_LOAD_PACE_N=8 KO_LOAD_MIX_WRITERS=8 KO_LOAD_ASK_N=${ASK_N:-2} ;;
  mixed) export KO_LOAD_CHAT_RATE=$RATE KO_LOAD_CHAT_N=8 KO_LOAD_MIX_WRITERS=8 ;;
esac
$HERE/run_row.sh live $NAME ${BINNAME:-ko-server-acct3} new $KIND "{\"KO_ACCT_FILE\":\"$R/res/acct-$NAME.jsonl\"${EXTRA:+,$EXTRA}}"
