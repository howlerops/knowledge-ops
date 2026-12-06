#!/usr/bin/env bash
# Spike 0116: one measurement stage at N seeded nodes. Usage: run_stage.sh N [reads|writes|all]
# Output: results/stage-N-<part>.jsonl (one JSON object per line). Needs a seeded database.
set -u
N=$1; PART=${2:-all}
C=$((N/200))
B=./target/release/bench
OUT=results
mkdir -p $OUT
free_gb() { df -BG --output=avail / | tail -1 | tr -dc 0-9; }
guard() { if [ "$(free_gb)" -lt 9 ]; then echo "free disk under 9 GB, stopping" >&2; exit 3; fi; }

if [ "$PART" = all ] || [ "$PART" = reads ]; then
  F=$OUT/stage-$N-reads.jsonl; : > $F
  $B sizes >> $F
  for R in 1 64; do
    for OP in get get_branch list_first list_page_mid old_get older_get old_list_first history log edges search; do
      guard; $B reads --op $OP --readers $R --secs 8 --nodes $N --seed-commits $C >> $F
    done
    # list everything of a type: fixed iterations (memory), fewer readers at the largest size
    RR=$R; if [ $R = 64 ] && [ $N -ge 500000 ]; then RR=16; fi
    IT=5; if [ $R = 64 ]; then IT=2; fi
    guard; $B reads --op list_all --readers $RR --iters $IT --nodes $N --seed-commits $C >> $F
    guard; $B reads --op old_list_all --readers $RR --iters $IT --nodes $N --seed-commits $C >> $F
  done
fi

if [ "$PART" = all ] || [ "$PART" = writes ]; then
  F=$OUT/stage-$N-writes.jsonl; : > $F
  cell() { # writers size extra...
    W=$1; S=$2; shift 2
    guard; $B reset --seed-commits $C >> $F
    $B writes --writers $W --size $S --secs 10 --max-rows 400000 --nodes $N "$@" >> $F
  }
  for W in 1 8 64; do for S in 1 10 100; do cell $W $S --mode update; done; done
  for W in 8 64; do for S in 1 10 100; do cell $W $S --mode update --unconditional --group; done; done
  for W in 8 64; do cell $W 10 --mode update --unconditional; done
  cell 8 10 --mode new
  cell 64 10 --mode new --unconditional --group
  # callers that wait a random time (up to 2 ms) after a lost race, and the cost of the WAL flush
  cell 8 10 --mode update --backoff-us 2000
  cell 64 10 --mode update --backoff-us 2000
  cell 1 10 --mode update --sync-off
  cell 8 10 --mode update --unconditional --group --sync-off
  # repeat the key cells
  for REP in 1 2; do cell 8 10 --mode update --run $REP; cell 64 10 --mode update --run $REP; cell 64 10 --mode update --unconditional --group --run $REP; done
  guard; $B reset --seed-commits $C >> $F
fi
