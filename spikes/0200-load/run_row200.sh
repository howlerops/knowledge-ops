#!/bin/bash
# Spike 0200 (0192's run_row.sh, no snapshot restore: the tenant is one database that grows, so every row starts from what the last one left). Ports 40100-40199, database ko_w200, scratch /var/tmp/ko-load200.
#   run_row200.sh start NAME ALREADY           start the server on the tenant, snapshot, settle, restart (time to ready; the text index catches up or rebuilds here)
#   run_row200.sh reads NAME ALREADY           search, open, Files list, Files content search at 1 and 8 clients
#   run_row200.sh rate  NAME ALREADY RATE      8 save-only writers paced at RATE saves a second in all (2 min) with 2 read clients beside them (search, open, Files list, Files content search in turn), tail 75 s
#   run_row200.sh stage NAME ALREADY RATES      one session for a stage: the read levels, then one save level per rate in RATES (comma separated, 120 s each), then the content searches; split into NAME_r<rate> after
#   run_row200.sh scrub NAME ALREADY           the erase row (KO_LOAD_ERASE_AT, KO_LOAD_ERASE_MODE=person, KO_LOAD_ERASE_WHO in the environment): probes while one person is erased
#   run_row200.sh rateonly NAME ALREADY RATE   the same without the read clients
# Result: $R/res/NAME.jsonl, with the server log gzipped, the job lease log, the claims and turns of the row, commits by message, transactions, the stub's /_stats and the queue every 5 s beside it.
set -u
REPO=/home/user/knowledge-ops
R=/var/tmp/ko-load200
. $R/env.sh
KIND=$1; NAME=$2; ALREADY=$3; RATE=${4:-0}
export KO_LOAD_NO_PROBE=${NOPROBE:-}
export KO_DRAIN_S=${KO_DRAIN_S:-900}
[ -z "${KO_FS_SECS:-}" ] && export KO_FS_SECS=$(( ALREADY < 60000 ? 120 : ALREADY < 150000 ? 300 : 600 ))
export KO_FS_LOG=$R/res/$NAME.fs.log
export KO_OPS_LOG_SCRUB=$R/res/$NAME.scrub.ops
PSQL="psql -h 127.0.0.1 -p 55432 -U ko -d ko_w200 -Atq"
cd $REPO/scripts/load
mkdir -p $R/res
rm -f $R/res/$NAME.* $R/stub-$NAME.txt
case $KIND in
  rate|rateonly|stage) export KO_LOAD_LATENCY_LIVE=${LAT:-0.2} KO_LOAD_SAVE_RATE=$RATE KO_LOAD_PACE_N=8 KO_LOAD_MIX_WRITERS=8 KO_LOAD_ASK_N=${ASK_N:-2} KO_LOAD_ASK_AS_READS=1 KO_TAIL_S=75 ;;
esac
python3 -I plans200.py $KIND $ALREADY $RATE ${KO_RATE_SECS:-120} || exit 1
case $KIND in
  start) PLANFILE=plan_start200.json ;;
  reads) PLANFILE=plan_reads200.json ;;
  stage) PLANFILE=plan_stage200.json ;;
  scrub) PLANFILE=plan_scrub200.json ;;
  rate|rateonly) PLANFILE=plan_${KIND}200_${RATE}.json ;;
esac
[ "$KIND" = rateonly ] && unset KO_LOAD_ASK_AS_READS
$PSQL -f $REPO/spikes/0192-load/jobtrig.sql
$PSQL -c "truncate spike_joblog"
M0=$($PSQL -c "select max(seq) from commits")
echo $M0 > $R/res/$NAME.m0
X0=$($PSQL -c "select xact_commit from pg_stat_database where datname='ko_w200'")
rm -f $R/logs/S1.server.log
( while true; do echo "$(date +%s.%N) $(curl -s http://127.0.0.1:40130/_stats)" >> $R/stub-$NAME.txt; sleep 2; done ) &
SP=$!
( while true; do echo "$(date +%s.%N) $($PSQL -F' ' -c "select coalesce(sum((state='queued')::int),0), coalesce(sum((state='leased')::int),0), coalesce(sum((state='queued' and coalesce(kind,'') not like 'pack_refresh%')::int),0), coalesce(sum((state='queued' and kind like 'pack_refresh%')::int),0) from jobs" | tr '|' ' ')" >> $R/res/$NAME.queue.txt; sleep 5; done ) &
QP=$!
# statements running longer than 2 s every 5 s, the server's CPU ticks (utime stime), RSS (kB) and the load average
( while true; do $PSQL -F' ' -c "select extract(epoch from now()), state, coalesce(wait_event_type,'-'), coalesce(wait_event,'-'), round(extract(epoch from now()-query_start)::numeric,1), left(regexp_replace(query, '\\s+', ' ', 'g'), 160) from pg_stat_activity where datname='ko_w200' and state <> 'idle' and pid <> pg_backend_pid() and now()-query_start > interval '2 seconds'" >> $R/res/$NAME.activity.txt; SPID=$(pgrep -f "^$R/ko-server" | head -1); [ -n "$SPID" ] && echo "$(date +%s) $(awk '{print $14, $15}' /proc/$SPID/stat 2>/dev/null) $(awk '/VmRSS/{print $2}' /proc/$SPID/status 2>/dev/null) $(cut -d' ' -f1 /proc/loadavg)" >> $R/res/$NAME.cpu.txt; sleep 5; done ) &
AP=$!
date +%s.%N > $R/res/$NAME.t0
echo "== $NAME start $(date +%T) load $(cut -d' ' -f1-3 /proc/loadavg) free $(df -BG --output=avail / | tail -1)"
python3 -I run_matrix200.py --plan $PLANFILE --out $R/res/$NAME.jsonl > $R/$NAME.out 2>&1
echo "== $NAME end $(date +%T)"
kill $SP $QP $AP 2>/dev/null; wait $SP $QP $AP 2>/dev/null
bash $(dirname "$(readlink -f "$0")")/post200.sh $NAME $KIND $X0
