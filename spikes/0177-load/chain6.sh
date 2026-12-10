#!/bin/bash
# Spike 0177: after chain5, the migrate row again (mig2) with the second server's own text index directory (mig1's second process shared the index lock)
cd "$(dirname "$0")" || exit 1
HERE=$(pwd)
R=/var/tmp/ko-load177
while pgrep -f chain5.sh >/dev/null; do sleep 5; done
echo "== mig2 start $(date +%T)" >> $R/chain5.log
rm -rf $R/index2
export KO_SECOND_INDEX_DIR=$R/index2
NOHOLD=1 $HERE/run_study.sh "mig2:migrate:0:0"
echo "chain6 finished $(date +%T)" >> $R/chain5.log
