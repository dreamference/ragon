#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,mac scope=shared kit=none tools=npm,node
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5941 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
# The runner's checkout is read only: install and test in a copy.
copy_source desktop/electron desktop/ui desktop/shared ragon-rs/web/static/phone.html || exit 1
cd "$fixture/source/desktop/electron"
install_js 2>&1 | tee "$RUN_EVIDENCE/npm-electron.log"
npx vitest run --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/electron.json" \
    src/environments.test.ts -t '#5941' 2>&1 | tee "$RUN_EVIDENCE/electron.log"
expect_vitest_passes "$RUN_EVIDENCE/electron.json" 1 '#5941'
# The editor passes the file it shows.
cd "$fixture/source/desktop/ui"
install_js 2>&1 | tee "$RUN_EVIDENCE/npm-ui.log"
npx vitest run --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/ui.json" \
    src/BottomPanel.test.tsx 2>&1 | tee "$RUN_EVIDENCE/ui.log"
expect_vitest_passes "$RUN_EVIDENCE/ui.json" 6
finish_run
