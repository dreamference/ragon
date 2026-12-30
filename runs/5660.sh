#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac,spark scope=shared
# Issue #5660: a first sign-in through the app server, by one-time code or API key, is stored.
# Runs the kit's `ragon app-server` against stand-in primaries on loopback, each case in a throwaway home of its own.
# covers: one-time code and API key from signed out, the next start, a key the primary does not know, the stored key entered again, another primary's answer, a newer sign-in, a new sign-in after a sign-out.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5660 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_kit
source "$RUN_REPO/runs/apart.bash"
if [[ $RUN_PLATFORM == mac ]]; then
    ragon="$RUN_KIT/bin/ragon"
else
    ragon=$(linux_launcher)
fi
"$ragon" --version < /dev/null | tee "$RUN_EVIDENCE/version.log"
"${apart[@]}" python3 "$RUN_REPO/runs/5660.py" "$ragon" "$RUN_EVIDENCE" 2>&1 | tee "$RUN_EVIDENCE/cases.log"
finish_run
