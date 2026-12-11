#!/bin/bash
# Spike 0200: what is kept of a row after it ended (run by run_row200.sh; also by hand for a row that was cut off): post200.sh NAME KIND [X0]. M0 is read from $R/res/NAME.m0.
set -u
REPO=/home/user/knowledge-ops
R=/var/tmp/ko-load200
. $R/env.sh
NAME=$1; KIND=${2:-rate}; X0=${3:-0}
M0=$(cat $R/res/$NAME.m0)
PSQL="psql -h 127.0.0.1 -p 55432 -U ko -d ko_w200 -Atq"
TEN=$($PSQL -c "select tenant from graphs")
$PSQL -c "copy (select ev, extract(epoch from at), id, pos, extract(epoch from enq), kind, attempts, older, payload_len, ref, extract(epoch from nb) from spike_joblog order by n) to stdout with csv" | gzip > $R/res/$NAME.joblog.csv.gz
# per claim of the row (statement "Marker TOKEN ..."): the first commit that made it and the source it derives from; per Turn: its token. Read through the row's own commits (primary key range), never a scan of the tenant.
$PSQL -c "copy (select regexp_replace(t.props->>'statement', '^Marker ([^ ]+) .*\$', '\\1') tok, min(c.meta->'derived_from'->>0) src, min(extract(epoch from c.at)) cat from commits c cross join lateral unnest(c.changed_nodes) n(id) join node_text t on t.tenant = c.tenant and t.node_id = n.id and t.seq = c.seq where c.tenant = '$TEN' and c.seq > $M0 and t.ty = 'Claim' and t.props->>'statement' like 'Marker %' group by 1) to stdout with csv" | gzip > $R/res/$NAME.claims.csv.gz
$PSQL -c "copy (select n.id, regexp_replace(t.props->>'noted', '^Marker ([^ ]+) .*\$', '\\1') from commits c cross join lateral unnest(c.changed_nodes) n(id) join node_text t on t.tenant = c.tenant and t.node_id = n.id and t.seq = c.seq where c.tenant = '$TEN' and c.seq > $M0 and t.ty = 'Turn' and t.props->>'noted' like 'Marker %') to stdout with csv" | gzip > $R/res/$NAME.turns.csv.gz
$PSQL -c "select m || ' | ' || count(*) from (select regexp_replace(coalesce(meta->>'message','?'), '[0-9]+', 'N', 'g') m from commits where tenant = '$TEN' and seq > $M0) t group by m order by 1" > $R/res/$NAME.commits.txt
$PSQL -c "select 'xacts ' || (xact_commit - $X0) || ' rollbacks ' || xact_rollback from pg_stat_database where datname='ko_w200'" > $R/res/$NAME.xacts.txt
{ echo "server error lines: $(grep -a -ci 'error\|deadlock\|panic' $R/logs/S1.server.log)"; grep -a -i 'error\|deadlock\|panic' $R/logs/S1.server.log | cut -c1-200 | head -5; } > $R/res/$NAME.errors.txt
gzip -c $R/logs/S1.server.log > $R/res/$NAME.server.log.gz
gzip -c $R/stub-$NAME.txt > $R/res/$NAME.stub.txt.gz; rm -f $R/stub-$NAME.txt
echo "size after: $($PSQL -c "select pg_database_size('ko_w200')") index dir: $(du -sb $R/index 2>/dev/null | cut -f1) free: $(df -BG --output=avail / | tail -1)" > $R/res/$NAME.sizes.txt
if [ "$KIND" = stage ]; then python3 -I $REPO/scripts/load/split200.py $R/res $NAME > $R/res/$NAME.split.txt 2>&1; fi
