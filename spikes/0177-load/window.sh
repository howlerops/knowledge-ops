#!/bin/bash
# Spike 0177: the work done while $R/hold keeps chain.sh's next batch from starting, after the limiter rows: (1) the build of the fixed server (fix.py, the pass clock for the drains of write requests), nothing else running;
# (2) the rows q8_10 and q8_15 again (they ran beside a niced build, results kept as q8_10build, q8_15build); (3) the fixed server at 7.5 a second and 0.2 s (r75fix). Then the hold is lifted.
HERE=$(dirname "$0")
R=/var/tmp/ko-load177
REPO=/home/user/knowledge-ops
while ! grep -q "q32_15 done\|q32_15 FAILED" $R/chain.log; do sleep 5; done
cd $REPO
python3 -I spikes/0177-load/fix.py
CARGO_INCREMENTAL=0 cargo build --release -p ko-api --bin ko-server > $R/build4.log 2>&1
cp target/release/ko-server $R/ko-server-fix
python3 - <<'PY'
import os
os.chdir('/home/user/knowledge-ops')
for p, a, b in (("crates/api/src/routes.rs", "                .with_pass_clock(ko_worker::monotonic_clock())\n", ""), ("crates/api/src/config.rs", "        .with_pass_clock(ko_worker::monotonic_clock())\n        .run_until_idle(chrono::Utc::now())", "        .run_until_idle(chrono::Utc::now())")):
    s = open(p).read()
    open(p, "w").write(s.replace(a, b))
PY
git diff --stat crates/api/src/routes.rs crates/api/src/config.rs > $R/unfix.txt
cd $HERE
for N in q8_10 q8_15; do
  for f in $R/res/$N.* $R/res/acct-$N.* $R/stub-$N.txt $R/done/$N; do [ -e "$f" ] && mv "$f" "${f/$N/${N}build}"; done
  for f in $REPO/scripts/load/results/0177/$N.* $REPO/scripts/load/results/0177/acct-$N.* $REPO/scripts/load/results/0177/stub-$N.*; do [ -e "$f" ] && mv "$f" "${f/$N/${N}build}"; done
done
NOHOLD=1 $HERE/run_study.sh "q8_10:saveask:10:0.2:8 q8_15:saveask:15:0.2:8"
BINNAME=ko-server-fix NOHOLD=1 $HERE/run_study.sh "r75fix:rate:7.5:0.2"
rm -f $R/hold
echo "window finished $(date +%T)"
