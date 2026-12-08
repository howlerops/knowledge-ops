#!/bin/bash
# Spike 0166 (0163's, names changed; the live rows take extra server variables): one row from the restored 10,000-record tenant. Ports 39900-39999, database ko_w166, scratch /var/tmp/ko-load166.
#   run_row.sh held NAME BINARY SEEDTAG PRE PAIRS LATENCY ENVJSON    the held backlog (the 0153 row at one lane): 8 writers save PRE captures each, PAIRS planted pairs, the worker is held until the end of the level
#   run_row.sh live NAME BINARY SEEDTAG ROW [ENVJSON]               a live row of 0151: ROW = reads | chat8 | save8 | save32, and of 0166: keepup (KO_LOAD_SAVE_GAP seconds after each save) | askdelay
#   run_row.sh start NAME BINARY SEEDTAG ENVJSON                    start the server on the tenant (the migration row), snapshot, settle
# Result: $R/res/NAME.jsonl; server log gzipped, commits by message, transactions, the stub's /_stats every 2 s beside it. PGLOG=1 sets log_min_duration_statement = 0 on the harness
# database for this row only (the cluster log is shared; its growth is reported).
set -u
REPO=/home/user/knowledge-ops
R=/var/tmp/ko-load166
KIND=$1; NAME=$2; BIN=$3; TAG=$4
export KO_LOAD_NO_PROBE=${NOPROBE:-} KO_LOAD_PAUSE_FILE=$R/pause KO_LOAD_API_PORT=39911 KO_LOAD_API2_PORT=39912 KO_LOAD_STUB_PORT=39910 KO_LOAD_PG_DB=ko_w166 KO_LOAD_ROOT=$R KO_LOAD_BIN=$R/$BIN
cd $REPO/scripts/load
case $KIND in
  held) E8=${8:-}; [ -z "$E8" ] && E8='{}'; export KO_PLAN_ENV="$E8"; PLANFILE=plan_fixed166.json ;;
  start) E5=${5:-}; [ -z "$E5" ] && E5='{}'; export KO_PLAN_ENV="$E5"; PLANFILE=plan_start166.json ;;
  live) E6=${6:-}; [ -z "$E6" ] && E6='{}'; export KO_PLAN_ENV="$E6"; PLANFILE=plan_live166_$5.json ;;
esac
PSQL="psql -h 127.0.0.1 -p 55432 -U ko -d ko_w166 -Atq"
$REPO/spikes/0166-load/dbsnap.sh restore $TAG || exit 1
if [ "${PREWARM:-0}" = 1 ]; then $PSQL -f $REPO/spikes/0166-load/prewarm.sql; fi
M0=$($PSQL -c "select max(seq) from commits")
X0=$($PSQL -c "select xact_commit from pg_stat_database where datname='ko_w166'")
PGLOGPOS=0
if [ "${PGLOG:-0}" = 1 ]; then
  psql -h 127.0.0.1 -p 55432 -U ko -d postgres -q -c "ALTER DATABASE ko_w166 SET log_min_duration_statement = 0"
  PGLOGPOS=$(stat -c %s /var/tmp/ko-pg/log)
fi
rm -f $R/logs/S1.server.log $R/res/$NAME.jsonl $R/stub-$NAME.txt
case $KIND in
  held) python3 -I plans166.py fixed 10000 ${6} ${5} ${7} ${9:-8} || exit 1 ;;
  start) python3 -I plans166.py start || exit 1 ;;
  live) python3 -I plans166.py live $5 10000 || exit 1 ;;
esac
( while true; do echo "$(date +%s.%N) $(curl -s http://127.0.0.1:39910/_stats)" >> $R/stub-$NAME.txt; sleep 2; done ) &
SP=$!
echo "== $NAME start $(date +%T)"
python3 -I run_matrix.py --plan $PLANFILE --out $R/res/$NAME.jsonl > $R/$NAME.out 2>&1
echo "== $NAME end $(date +%T)"
kill $SP 2>/dev/null; wait $SP 2>/dev/null
$PSQL -c "select m || ' | ' || c || ' | ' || count(*) from (select regexp_replace(coalesce(meta->>'message','?'), '[0-9]+', 'N', 'g') m, (meta->'cause')::text c from commits where seq > $M0) t group by m, c order by 1" > $R/res/$NAME.commits.txt
$PSQL -c "select 'xacts ' || (xact_commit - $X0) || ' rollbacks ' || xact_rollback from pg_stat_database where datname='ko_w166'" > $R/res/$NAME.xacts.txt
if [ "${PGLOG:-0}" = 1 ]; then
  psql -h 127.0.0.1 -p 55432 -U ko -d postgres -q -c "ALTER DATABASE ko_w166 RESET log_min_duration_statement"
  tail -c +$((PGLOGPOS+1)) /var/tmp/ko-pg/log | gzip > $R/res/$NAME.pglog.gz
  echo "pg log grew $(( $(stat -c %s /var/tmp/ko-pg/log) - PGLOGPOS )) bytes" >> $R/res/$NAME.xacts.txt
fi
gzip -c $R/logs/S1.server.log > $R/res/$NAME.server.log.gz
