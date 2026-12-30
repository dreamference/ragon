#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=node,npm,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5634 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
select_run_python
copy_source desktop dreamference ragon-rs/web ragon-rs/vectors
cd "$fixture/source/desktop/electron"
install_js
RAGON_REAL_PYTHON="$RUN_PYTHON" npm test -- src/night.test.ts -t '#5634' --reporter=json --outputFile="$RUN_EVIDENCE/5634.json"
expect_vitest_passes "$RUN_EVIDENCE/5634.json" 1 '#5634'
finish_run
