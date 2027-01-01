#!/usr/bin/env bash
# Tracker #7156. The booked runner's deployed model reads three local browser fixtures.
# est_minutes=6 needs=model platform=linux scope=shared kit=required tools=python3.11,curl
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7156 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=model'
require_linux
require_kit
: "${DREAMFERENCE_VLLM_HOST:?name the booked model endpoint}"
: "${RAGON_BROWSER_EXECUTABLE:?point to the verified Chromium executable}"
[[ $RAGON_BROWSER_EXECUTABLE == /* && -x $RAGON_BROWSER_EXECUTABLE ]]
ragon=$(linux_launcher)
prepare_run_python pillow || exit 1
cd "$RUN_REPO"
rc=0
scripts/qa/browser_smoke_nightly.sh --ragon "$ragon" --chromium "$RAGON_BROWSER_EXECUTABLE" \
    --out "$RUN_EVIDENCE" || rc=$?
[[ $rc != 75 ]] || block_run 'a benchmark holds the model server'
[[ $rc == 0 ]] || exit 1
finish_run
