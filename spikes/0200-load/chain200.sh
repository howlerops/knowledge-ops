#!/bin/bash
# Spike 0200: the stages one after the other. A step whose marker $R/done/NAME exists is skipped (run again after a container restart; a row that was cut off has no marker and runs again from the start,
# a bulk growth resumes from the last replica committed). The server is not running between steps (every row starts its own server and stops it).
#   chain200.sh "30000 100000"          the stages to run, each: grow, vacuum, start row, reads row, saves at 10, 25 and 50 a second
#   RATES="10 25 50"  the rates of the stage as separate sessions (30,000); STAGE_RATES=2,5,10 one session for the stage (reads, those rates, content searches)
R=/var/tmp/ko-load200
HERE=$(dirname "$(readlink -f "$0")")
mkdir -p $R/done $R/res $R/bin
# the scripts that run are copies (bash reads a script while it runs: editing the original under a running chain breaks it)
cp $HERE/run_row200.sh $HERE/post200.sh $HERE/bulkclone.py $R/bin/
HERE=$R/bin
PSQL="psql -h 127.0.0.1 -p 55432 -U ko -d ko_w200 -Atq"
alive() { pg_isready -h 127.0.0.1 -p 55432 -q || { pg_ctlcluster 16 ko start; until pg_isready -h 127.0.0.1 -p 55432 -q; do sleep 2; done; }; }
free_gb() { df -BG --output=avail / | tail -1 | tr -dc 0-9; }
records() { $PSQL -c "select count(distinct node_id) from node_versions where ty in ('Turn','FileItem') and not deleted"; }
step() { # step NAME cmd...
  local N=$1; shift
  [ -f $R/done/$N ] && { echo "== $N already done"; return 0; }
  while [ -f $R/hold ]; do sleep 5; done
  alive
  if [ "$(free_gb)" -lt 6 ]; then echo "STOP: free disk $(free_gb) GB before $N"; exit 3; fi
  echo "== $N $(date +%T) free $(free_gb) GB load $(cut -d' ' -f1-3 /proc/loadavg)"
  "$@" && touch $R/done/$N
}
row() { "$HERE/run_row200.sh" "$@" && grep -q '"event": "end"' $R/res/$2.jsonl; }
for STAGE in $1; do
  K=$((STAGE / 1000))
  step s${K}_grow python3 -I $HERE/bulkclone.py grow ko_w200 $STAGE 4 || exit 1
  step s${K}_vacuum bash -c "t0=\$(date +%s); $PSQL -c 'VACUUM (ANALYZE)' && t1=\$(date +%s) && $PSQL -c CHECKPOINT && echo vacuum_analyze_s \$((t1 - t0)) checkpoint_s \$((\$(date +%s) - t1)) > $R/res/s${K}_vacuum.txt"
  step s${K}_sizes bash -c "$PSQL -F' ' -c \"select 'db_bytes', pg_database_size('ko_w200')\" > $R/res/s${K}_sizes.txt; $PSQL -F' ' -c \"select 'rel', c.relname, c.relkind, pg_relation_size(c.oid), pg_total_relation_size(c.oid) from pg_class c join pg_namespace n on n.oid = c.relnamespace where n.nspname = 'public' and c.relkind in ('r','i','t','p') and pg_relation_size(c.oid) > 8000000 order by pg_relation_size(c.oid) desc\" >> $R/res/s${K}_sizes.txt; $PSQL -F' ' -c \"select 'wal_bytes', sum(size) from pg_ls_waldir()\" >> $R/res/s${K}_sizes.txt; df -B1 --output=avail / | tail -1 | sed 's/^/free_bytes /' >> $R/res/s${K}_sizes.txt"
  N=$(records)
  if [ -n "${STAGE_RATES:-}" ]; then  # one session for the stage: reads, then these rates, then the content searches
    step s${K}_stage row stage s${K}_stage $N $STAGE_RATES || exit 1
  else
    step s${K}_start row start s${K}_start $N || exit 1
    step s${K}_reads row reads s${K}_reads $N || exit 1
    for RATE in ${RATES:-10 25 50}; do
      N=$(records)
      step s${K}_r${RATE} row rate s${K}_r${RATE} $N $RATE || exit 1
    done
  fi
done
echo "batch finished $(date +%T)"
