#!/usr/bin/env bash
# Spike 0116: where does erased text still live after purge_history? Read-only greps of the server's
# own files (needs read access to the data directory). Run on a seeded database (10,000 nodes is enough).
# Steps: write 5 versions of 20 nodes holding a marker, erase + purge, then look for the marker in
# every relation file of the database and in the WAL, after the purge, after VACUUM and after VACUUM FULL.
set -u
B=./target/release/bench
P="psql -X -At postgres://ko@127.0.0.1:55432/ko_w116"
DATA=$($P -c "show data_directory")
DBOID=$($P -c "select oid from pg_database where datname = 'ko_w116'")
MARK=zebrafish4242
count_files() { # directory, label
  local n=0; local list=""
  while IFS= read -r f; do n=$((n+1)); list="$list $(basename "$f")"; done < <(grep -rl -a "$MARK" "$1" 2>/dev/null)
  echo "$2: files containing the marker: $n"
}
rel() { $P -c "select pg_relation_filepath('$1')" | xargs -n1 basename; }
$B erase --nodes 10000 --targets 20 --versions 5 --run 4242 --no-vacuum > /tmp/claude-0/erase-phys.json
$P -c "checkpoint"
echo "marker rows in node_versions (SQL): $($P -c "select count(*) from node_versions where props::text like '%$MARK%'")"
for t in node_versions node_versions_tokens; do
  f=$DATA/$($P -c "select pg_relation_filepath('$t')")
  echo "after purge, before VACUUM: $t file has marker: $(grep -c -a "$MARK" "$f" 2>/dev/null)"
done
count_files "$DATA/base/$DBOID" "after purge, before VACUUM, whole database"
count_files "$DATA/pg_wal" "WAL"
$P -c "vacuum node_versions" >/dev/null; $P -c "checkpoint"
for t in node_versions node_versions_tokens; do
  f=$DATA/$($P -c "select pg_relation_filepath('$t')")
  echo "after VACUUM: $t file has marker: $(grep -c -a "$MARK" "$f" 2>/dev/null)"
done
$P -c "vacuum full node_versions" >/dev/null; $P -c "checkpoint"
for t in node_versions node_versions_tokens; do
  f=$DATA/$($P -c "select pg_relation_filepath('$t')")
  echo "after VACUUM FULL: $t file has marker: $(grep -c -a "$MARK" "$f" 2>/dev/null)"
done
count_files "$DATA/base/$DBOID" "after VACUUM FULL, whole database"
count_files "$DATA/pg_wal" "WAL after VACUUM FULL (segments are recycled, not erased)"
