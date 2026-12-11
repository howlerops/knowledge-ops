#!/bin/bash
# Spike 0177 (0163's, names changed; the live rows take extra server variables): one row from the restored 10,000-record tenant. Ports 39900-39999, database ko_w192, scratch /var/tmp/ko-load192.
#   run_row.sh held NAME BINARY SEEDTAG PRE PAIRS LATENCY ENVJSON    the held backlog (the 0153 row at one lane): 8 writers save PRE captures each, PAIRS planted pairs, the worker is held until the end of the level
#   run_row.sh live NAME BINARY SEEDTAG ROW [ENVJSON]               a live row of 0151: ROW = reads | chat8 | save8 | save32, and of 0177: keepup (KO_LOAD_SAVE_GAP seconds after each save) | askdelay
#   run_row.sh start NAME BINARY SEEDTAG ENVJSON                    start the server on the tenant (the migration row), snapshot, settle
# Result: $R/res/NAME.jsonl; server log gzipped, commits by message, transactions, the stub's /_stats every 2 s beside it. PGLOG=1 sets log_min_duration_statement = 0 on the harness
# database for this row only (the cluster log is shared; its growth is reported).
set -u
REPO=/home/user/knowledge-ops
R=/var/tmp/ko-load192
KIND=$1; NAME=$2; BIN=$3; TAG=$4
export KO_LOAD_NO_PROBE=${NOPROBE:-} KO_LOAD_PAUSE_FILE=$R/pause KO_LOAD_API_PORT=39931 KO_LOAD_API2_PORT=39932 KO_LOAD_STUB_PORT=39930 KO_LOAD_PG_DB=ko_w192 KO_LOAD_ROOT=$R KO_LOAD_BIN=$R/$BIN
cd $REPO/scripts/load
case $KIND in
  held) E8=${8:-}; [ -z "$E8" ] && E8='{}'; export KO_PLAN_ENV="$E8"; PLANFILE=plan_fixed192.json ;;
  start) E5=${5:-}; [ -z "$E5" ] && E5='{}'; export KO_PLAN_ENV="$E5"; PLANFILE=plan_start192.json ;;
  live) E6=${6:-}; [ -z "$E6" ] && E6='{}'; export KO_PLAN_ENV="$E6"; PLANFILE=plan_live192_$5.json ;;
esac
PSQL="psql -h 127.0.0.1 -p 55432 -U ko -d ko_w192 -Atq"
$REPO/spikes/0192-load/dbsnap.sh restore $TAG || exit 1
if [ "${PREWARM:-0}" = 1 ]; then $PSQL -f $REPO/spikes/0192-load/prewarm.sql; fi
$PSQL -f $REPO/spikes/0192-load/jobtrig.sql
M0=$($PSQL -c "select max(seq) from commits")
echo $M0 > $R/res/$NAME.m0
X0=$($PSQL -c "select xact_commit from pg_stat_database where datname='ko_w192'")
PGLOGPOS=0
if [ "${PGLOG:-0}" = 1 ]; then
  psql -h 127.0.0.1 -p 55432 -U ko -d postgres -q -c "ALTER DATABASE ko_w192 SET log_min_duration_statement = ${PGLOG_MIN:-0}"
  PGLOGPOS=$(stat -c %s /var/tmp/ko-pg/log)
fi
rm -f $R/logs/S1.server.log $R/res/$NAME.jsonl $R/stub-$NAME.txt
case $KIND in
  held) python3 -I plans192.py fixed 10000 ${6} ${5} ${7} ${9:-8} || exit 1 ;;
  start) python3 -I plans192.py start || exit 1 ;;
  live) python3 -I plans192.py live $5 ${ALREADY:-10000} || exit 1 ;;
esac
( while true; do echo "$(date +%s.%N) $(curl -s http://127.0.0.1:39930/_stats)" >> $R/stub-$NAME.txt; sleep 2; done ) &
SP=$!
rm -f $R/res/$NAME.queue.txt
# spec 0177: queue length every 5 s: epoch, queued, leased, queued other than pack refresh, queued pack refresh
( while true; do echo "$(date +%s.%N) $($PSQL -F' ' -c "select coalesce(sum((state='queued')::int),0), coalesce(sum((state='leased')::int),0), coalesce(sum((state='queued' and coalesce(kind,'') not like 'pack_refresh%')::int),0), coalesce(sum((state='queued' and kind like 'pack_refresh%')::int),0) from jobs" | tr '|' ' ')" >> $R/res/$NAME.queue.txt; sleep 5; done ) &
QP=$!
# spec 0177: statements running longer than 2 s (every 5 s), and the server's CPU ticks (utime stime)
rm -f $R/res/$NAME.activity.txt $R/res/$NAME.cpu.txt
( while true; do $PSQL -F' ' -c "select extract(epoch from now()), state, coalesce(wait_event_type,'-'), coalesce(wait_event,'-'), round(extract(epoch from now()-query_start)::numeric,1), left(regexp_replace(query, '\\s+', ' ', 'g'), 160) from pg_stat_activity where datname='ko_w192' and state <> 'idle' and pid <> pg_backend_pid() and now()-query_start > interval '2 seconds'" >> $R/res/$NAME.activity.txt; SPID=$(pgrep -f "$R/$BIN" | head -1); [ -n "$SPID" ] && echo "$(date +%s) $(awk '{print $14, $15}' /proc/$SPID/stat 2>/dev/null)" >> $R/res/$NAME.cpu.txt; sleep 5; done ) &
AP=$!
# spec 0177: PROF=1: when the first pack refresh is leased, 8 gdb stack samples of the server (scripts/load/prof.py; the pid is the one found by pgrep on this row's binary)
PP=
if [ "${PROF:-0}" = 2 ]; then
  ( until [ "$($PSQL -c "select count(*) from spike_joblog where ev='lease' and kind like 'pack_refresh%'")" -gt 0 ] 2>/dev/null; do sleep 1; done; sleep 20; SPID=$(pgrep -f "$R/$BIN" | head -1); python3 -I $REPO/spikes/0192-load/thread_cpu.py $SPID 10 > $R/res/$NAME.threads.txt 2>&1 ) &
  PP=$!
fi
if [ "${PROF:-0}" = 1 ]; then
  ( until [ "$($PSQL -c "select count(*) from spike_joblog where ev='lease' and kind like 'pack_refresh%'")" -gt 0 ] 2>/dev/null; do sleep 1; done; sleep 8; SPID=$(pgrep -f "$R/$BIN" | head -1); python3 -I $REPO/scripts/load/prof.py $SPID 8 > $R/res/$NAME.prof.txt 2>&1 ) &
  PP=$!
fi
echo "== $NAME start $(date +%T)"
python3 -I run_matrix.py --plan $PLANFILE --out $R/res/$NAME.jsonl > $R/$NAME.out 2>&1
echo "== $NAME end $(date +%T)"
kill $SP $QP $AP $PP 2>/dev/null; wait $SP $QP $AP $PP 2>/dev/null
$PSQL -c "copy (select ev, extract(epoch from at), id, pos, extract(epoch from enq), kind, attempts, older, payload_len, ref, extract(epoch from nb) from spike_joblog order by n) to stdout with csv" | gzip > $R/res/$NAME.joblog.csv.gz
# spec 0177: per claim (statement "Marker TOKEN ..."): the first commit that made it, the source it derives from; per Turn: its token (the Remember job's `turn`)
$PSQL -c "copy (select regexp_replace(t.props->>'statement', '^Marker ([^ ]+) .*\$', '\\1') tok, min(c.meta->'derived_from'->>0) src, min(extract(epoch from c.at)) cat from node_text t join commits c on c.tenant = t.tenant and c.seq = t.seq where t.ty = 'Claim' and t.props->>'statement' like 'Marker %' group by 1) to stdout with csv" | gzip > $R/res/$NAME.claims.csv.gz
$PSQL -c "copy (select node_id, regexp_replace(props->>'noted', '^Marker ([^ ]+) .*\$', '\\1') tok from node_text where ty = 'Turn' and props->>'noted' like 'Marker %') to stdout with csv" | gzip > $R/res/$NAME.turns.csv.gz
python3 -I $REPO/scripts/load/behind192.py ko_w192 $M0 --json > $R/res/$NAME.behind.json 2> $R/res/$NAME.behind.err
$PSQL -c "copy (select seq, extract(epoch from at), meta->>'message', left((meta->'cause')::text, 80), array_length(changed_nodes,1) from commits where seq > $M0 order by seq) to stdout with csv" | gzip > $R/res/$NAME.commitlog.csv.gz
$PSQL -c "select m || ' | ' || c || ' | ' || count(*) from (select regexp_replace(coalesce(meta->>'message','?'), '[0-9]+', 'N', 'g') m, (meta->'cause')::text c from commits where seq > $M0) t group by m, c order by 1" > $R/res/$NAME.commits.txt
$PSQL -c "select 'xacts ' || (xact_commit - $X0) || ' rollbacks ' || xact_rollback from pg_stat_database where datname='ko_w192'" > $R/res/$NAME.xacts.txt
if [ "${PGLOG:-0}" = 1 ]; then
  psql -h 127.0.0.1 -p 55432 -U ko -d postgres -q -c "ALTER DATABASE ko_w192 RESET log_min_duration_statement"
  tail -c +$((PGLOGPOS+1)) /var/tmp/ko-pg/log | gzip > $R/res/$NAME.pglog.gz
  echo "pg log grew $(( $(stat -c %s /var/tmp/ko-pg/log) - PGLOGPOS )) bytes" >> $R/res/$NAME.xacts.txt
fi
# spec 0177: the migrate timing lines of both processes and any error line of the second process (no values, the lines only)
{ echo "server1: $(grep -a 'SPIKE migrate' $R/logs/S1.server.log | head -2 | tr '\n' ' ')"; echo "server2: $(grep -a 'SPIKE migrate' $R/logs/S1.server2.log 2>/dev/null | head -2 | tr '\n' ' ')"; echo "server2 error lines: $(grep -a -ci 'error\|deadlock\|panic' $R/logs/S1.server2.log 2>/dev/null)"; echo "server1 error lines: $(grep -a -ci 'error\|deadlock\|panic' $R/logs/S1.server.log)"; grep -a -i 'error\|deadlock\|panic' $R/logs/S1.server2.log 2>/dev/null | cut -c1-200 | head -5; } > $R/res/$NAME.migrate.txt
gzip -c $R/logs/S1.server.log > $R/res/$NAME.server.log.gz
