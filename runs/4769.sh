#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac scope=shared tools=python3.11
# Bug #4769: a refused or failed sign-in at a second primary keeps the first sign-in.
# The #5076 fixture proves two separate authorities over TLS using the kit's launcher.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4769 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_kit
select_run_python
if [[ $RUN_PLATFORM == linux ]]; then
    ragon=$(linux_launcher)
else
    ragon="$RUN_KIT/bin/ragon"
    if [[ ! -x $ragon ]]; then
        ragon="$RUN_KIT/ragon"
    fi
fi

# Check preservation before replacement, the single entry after consent and success,
# and the current behavior for legacy files, API keys, and sign-out.
"$RUN_PYTHON" "$RUN_REPO/runs/5076.py" "$ragon" "$RUN_EVIDENCE" \
    replace unreachable old_file one_kind sign_out 2>&1 | tee "$RUN_EVIDENCE/sign-in.log"
finish_run
