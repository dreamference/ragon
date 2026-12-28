#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac,spark
# Issue #5076: a client holds one sign-in, for one primary.
# Runs the kit's ragon against stand-in primaries on loopback, each case in a throwaway home of its own.
# covers: first sign-in, replace, changed identity, a gate without proof, renewal, another address, another machine of the cluster, unreachable, sign-out, key and account, unattended key, old file, accounts off, another cluster.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5076 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_kit
if [[ $RUN_PLATFORM == mac ]]; then
    ragon="$RUN_KIT/bin/ragon"
else
    ragon=$(linux_launcher)
fi
"$ragon" --version < /dev/null | tee "$RUN_EVIDENCE/version.log"
python3 "$RUN_REPO/runs/5076.py" "$ragon" "$RUN_EVIDENCE" 2>&1 | tee "$RUN_EVIDENCE/cases.log"
finish_run
