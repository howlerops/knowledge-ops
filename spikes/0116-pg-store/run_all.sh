#!/usr/bin/env bash
# Spike 0116: clean seed, sizes, stage and erasure runs at 100,000 and 500,000 nodes, then a clean 10,000 seed.
set -u
B=./target/release/bench
OUT=results
free_gb() { df -BG --output=avail / | tail -1 | tr -dc 0-9; }
for N in 100000 500000 10000; do
  C=$((N/200))
  if [ "$(free_gb)" -lt 10 ]; then echo "free disk low, stopping" >&2; exit 3; fi
  $B wipe >/dev/null; $B init >/dev/null
  $B seed --from 0 --to $N > $OUT/seed-$N.jsonl
  $B sizes > $OUT/sizes-$N.jsonl
  if [ $N != 10000 ]; then
    ./run_stage.sh $N all
    F=$OUT/stage-$N-erase.jsonl; : > $F
    for T in 100 1000; do
      $B reset --seed-commits $C >> $F
      $B erase --nodes $N --targets $T --versions 5 --run $T >> $F
    done
    $B reset --seed-commits $C >> $F
    $B erase --nodes $N --targets 100 --versions 5 --remove --run 7 >> $F
    $B reset --seed-commits $C >> $F
    $B hot --updates 1000 --nodes $N >> $F
    $B reset --seed-commits $C >> $F
  fi
done
echo done
