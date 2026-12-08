#!/bin/bash
# Spike 0153: put the seeded tenant back before each lane-count row, so every row starts from the same 10,000 records.
#   restore.sh snapshot   after the seed: copy the database (as a template database) and the data and index directories
#   restore.sh restore    before a row: new database from the template, data and index directories copied back
# Needs nothing running on the harness database. The database is reached without a password (trust auth on the local port), no URL is written here.
set -e
ROOT=/var/tmp/ko-load153
PSQL="psql -h 127.0.0.1 -p 55432 -U ko -d postgres -v ON_ERROR_STOP=1 -q"
case "$1" in
  snapshot)
    $PSQL -c "DROP DATABASE IF EXISTS ko_w153_seed WITH (FORCE)"
    $PSQL -c "CREATE DATABASE ko_w153_seed TEMPLATE ko_w153"
    rm -rf "$ROOT/snap"; mkdir -p "$ROOT/snap"
    cp -a "$ROOT/run.S1" "$ROOT/snap/run.S1"
    cp -a "$ROOT/index" "$ROOT/snap/index"
    du -sh "$ROOT/snap"/* ;;
  restore)
    $PSQL -c "DROP DATABASE IF EXISTS ko_w153 WITH (FORCE)"
    $PSQL -c "CREATE DATABASE ko_w153 TEMPLATE ko_w153_seed"
    rm -rf "$ROOT/run.S1" "$ROOT/index"
    cp -a "$ROOT/snap/run.S1" "$ROOT/run.S1"
    cp -a "$ROOT/snap/index" "$ROOT/index" ;;
  *) echo "usage: $0 snapshot|restore"; exit 2 ;;
esac
