#!/bin/bash
# Spike 0154: the held-backlog rows (C = KO_PROTO_BATCH_BYPROP=1, one read for the conflicts of all claims of a pack; ABC = all three; off* = no accounting file), one after the other, each from the restored tenant. One binary (ko-server-proto = proto.patch applied), the prototypes are
# switched by environment: base (accounting only), A (KO_PROTO_ONE_PACK_COMMIT=1), B (KO_PROTO_MEMO=1), AB (both). "off" rows leave KO_ACCT_FILE unset.
#   run_all.sh "base-1 AB-1 A-1 B-1 base-2 AB-2 A-2 B-2 C-1 ABC-1 C-2 ABC-2 off-1 off-2 offABC-1 offABC-2"
R=/var/tmp/ko-load154
HERE=$(dirname "$0")
for N in $1; do
  case $N in
    base-*) E="{\"KO_ACCT_FILE\":\"$R/res/acct-$N.jsonl\"}" ;;
    A-*)    E="{\"KO_ACCT_FILE\":\"$R/res/acct-$N.jsonl\",\"KO_PROTO_ONE_PACK_COMMIT\":\"1\"}" ;;
    B-*)    E="{\"KO_ACCT_FILE\":\"$R/res/acct-$N.jsonl\",\"KO_PROTO_MEMO\":\"1\"}" ;;
    AB-*)   E="{\"KO_ACCT_FILE\":\"$R/res/acct-$N.jsonl\",\"KO_PROTO_ONE_PACK_COMMIT\":\"1\",\"KO_PROTO_MEMO\":\"1\"}" ;;
    C-*)    E="{\"KO_ACCT_FILE\":\"$R/res/acct-$N.jsonl\",\"KO_PROTO_BATCH_BYPROP\":\"1\"}" ;;
    ABC-*)  E="{\"KO_ACCT_FILE\":\"$R/res/acct-$N.jsonl\",\"KO_PROTO_ONE_PACK_COMMIT\":\"1\",\"KO_PROTO_MEMO\":\"1\",\"KO_PROTO_BATCH_BYPROP\":\"1\"}" ;;
    off-*)  E="{}" ;;
    baseC-*) E="{\"KO_ACCT_FILE\":\"$R/res/acct-$N.jsonl\"}" ;;
    offABC-*) E="{\"KO_PROTO_ONE_PACK_COMMIT\":\"1\",\"KO_PROTO_MEMO\":\"1\",\"KO_PROTO_BATCH_BYPROP\":\"1\"}" ;;
    offAB-*) E="{\"KO_PROTO_ONE_PACK_COMMIT\":\"1\",\"KO_PROTO_MEMO\":\"1\"}" ;;
  esac
  rm -f $R/res/acct-$N.jsonl
  $HERE/run_row.sh $N ${BIN:-ko-server-proto} 10000 "$E"
done
