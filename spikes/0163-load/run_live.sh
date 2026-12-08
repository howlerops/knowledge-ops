#!/bin/bash
# Spike 0163: the live rows (the stock HEAD binary, no patch), each from the restored tenant (seed tag "new" = the tenant after the migration and a VACUUM ANALYZE).
#   run_live.sh "reads chat8 save8 save32"
R=/var/tmp/ko-load163
HERE=$(dirname "$0")
for N in $1; do
  $HERE/run_row.sh live live-$N ${BIN:-ko-server-stock} new $N
done
