#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=git,node,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6190 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web ragon-rs/tests/fixtures ragon-rs/vectors
cd "$fixture/source/desktop/ui"
install_js
npm test -- "src/AppCommandFailure.test.tsx" -t '#6190' --reporter=json --outputFile="$RUN_EVIDENCE/regression.json"
expect_vitest_passes "$RUN_EVIDENCE/regression.json" 5 '#6190'
finish_run
