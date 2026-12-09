#!/bin/bash
# Spike 0174: a seeded tenant is kept as a template database plus the data and index directories, and put back before each row.
#   dbsnap.sh snapshot TAG    after a seed or a migration: database ko_w174 -> template ko_w174_TAG, run.S1 and index copied to $ROOT/snap-TAG
#   dbsnap.sh restore TAG     before a row: ko_w174 recreated from ko_w174_TAG, data and index directories copied back
# The database is reached without a password (trust auth on the local port); no URL is written here. Only databases named ko_w174* are touched.
set -e
ROOT=/var/tmp/ko-load174
PSQL="psql -h 127.0.0.1 -p 55432 -U ko -d postgres -v ON_ERROR_STOP=1 -q"
TAG=$2
case "$1" in
  snapshot)
    $PSQL -c "DROP DATABASE IF EXISTS ko_w174_$TAG WITH (FORCE)"
    $PSQL -c "CREATE DATABASE ko_w174_$TAG TEMPLATE ko_w174"
    rm -rf "$ROOT/snap-$TAG"; mkdir -p "$ROOT/snap-$TAG"
    cp -a "$ROOT/run.S1" "$ROOT/snap-$TAG/run.S1"
    cp -a "$ROOT/index" "$ROOT/snap-$TAG/index"
    du -sh "$ROOT/snap-$TAG"/* ;;
  restore)
    $PSQL -c "DROP DATABASE IF EXISTS ko_w174 WITH (FORCE)"
    $PSQL -c "CREATE DATABASE ko_w174 TEMPLATE ko_w174_$TAG"
    rm -rf "$ROOT/run.S1" "$ROOT/index"
    cp -a "$ROOT/snap-$TAG/run.S1" "$ROOT/run.S1"
    cp -a "$ROOT/snap-$TAG/index" "$ROOT/index" ;;
  *) echo "usage: $0 snapshot|restore TAG"; exit 2 ;;
esac
