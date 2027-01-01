#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark scope=shared kit=none tools=git,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6798 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
bash "$RUN_REPO/runs/test-ci-result.bash" 2>&1 | tee "$RUN_EVIDENCE/hosted-evidence.log"
finish_run
