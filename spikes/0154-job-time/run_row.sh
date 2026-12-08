#!/bin/bash
# Spike 0154: one held-backlog row (the 0153 row at one lane) from the restored 10,000-record tenant.
#   run_row.sh NAME BINARY ALREADY [ENVJSON]    e.g. run_row.sh base-a ko-server-acct 9998 '{"KO_ACCT_FILE":"/var/tmp/ko-load154/acct-base-a.jsonl"}'
# Ports 39900-39999, database ko_w154 (template ko_w154_seed), scratch /var/tmp/ko-load154. Result: /var/tmp/ko-load154/res/NAME.jsonl (copied to
# scripts/load/results/0154-NAME.jsonl by the caller), server log gzipped beside it. Every 2 s the stub's /_stats is appended to stub-NAME.txt.
set -u
REPO=/home/user/knowledge-ops
R=/var/tmp/ko-load154
export KO_LOAD_PAUSE_FILE=$R/pause KO_LOAD_API_PORT=39911 KO_LOAD_API2_PORT=39912 KO_LOAD_STUB_PORT=39910 KO_LOAD_PG_DB=ko_w154 KO_LOAD_ROOT=$R KO_LOAD_BIN=$R/$2
NAME=$1
ENVJ=${4:-'{}'}; export KO_PLAN_ENV="$ENVJ"
cd $REPO/scripts/load
$REPO/spikes/0154-job-time/restore.sh restore || exit 1
PSQL="psql -h 127.0.0.1 -p 55432 -U ko -d ko_w154 -Atq"
M0=$($PSQL -c "select max(seq) from commits")
X0=$($PSQL -c "select xact_commit from pg_stat_database where datname='ko_w154'")
PGLOGPOS=0
if [ "${PGLOG:-0}" = 1 ]; then   # every statement of this database, with its parameters, into the cluster log (database setting; it goes with the database)
  psql -h 127.0.0.1 -p 55432 -U ko -d postgres -q -c "ALTER DATABASE ko_w154 SET log_min_duration_statement = 0"
  PGLOGPOS=$(stat -c %s /var/tmp/ko-pg/log)
fi
rm -f $R/logs/S1.server.log $R/res/$NAME.jsonl $R/stub-$NAME.txt
python3 -I plans154.py fixed $3 || exit 1
( while true; do echo "$(date +%s.%N) $(curl -s http://127.0.0.1:39910/_stats)" >> $R/stub-$NAME.txt; sleep 2; done ) &
SP=$!
echo "== $NAME start $(date +%T)"
python3 -I run_matrix.py --plan plan_fixed154.json --out $R/res/$NAME.jsonl > $R/$NAME.out 2>&1
echo "== $NAME end $(date +%T)"
kill $SP 2>/dev/null; wait $SP 2>/dev/null
$PSQL -c "select m || ' | ' || c || ' | ' || count(*) from (select regexp_replace(coalesce(meta->>'message','?'), '[0-9]+', 'N', 'g') m, (meta->'cause')::text c from commits where seq > $M0) t group by m, c order by 1" > $R/res/$NAME.commits.txt
$PSQL -c "select 'xacts ' || (xact_commit - $X0) || ' rollbacks ' || xact_rollback from pg_stat_database where datname='ko_w154'" > $R/res/$NAME.xacts.txt
if [ "${PGLOG:-0}" = 1 ]; then tail -c +$((PGLOGPOS+1)) /var/tmp/ko-pg/log | gzip > $R/res/$NAME.pglog.gz; fi
gzip -c $R/logs/S1.server.log > $R/res/$NAME.server.log.gz
