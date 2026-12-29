#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared kit=none
# covers: New project, Edit project and Add folder on a bare model server without accounts, in the app's window code.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4683 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web ragon-rs/tests/fixtures ragon-rs/vectors || exit 1
cd "$fixture/source/desktop/ui" || exit 1
install_js || exit 1
npm test -- src/account.test.ts src/appSignedOut.test.tsx -t '#4683' \
    --reporter=json --outputFile="$RUN_EVIDENCE/projects.json" || exit 1
expect_vitest_passes "$RUN_EVIDENCE/projects.json" 5 '#4683' || exit 1
finish_run
