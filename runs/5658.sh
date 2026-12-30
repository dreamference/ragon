#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac,spark scope=shared kit=none tools=npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5658 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source desktop ragon-rs/web/vectors/approval-scope.json
cd "$fixture/source/desktop/electron"
install_js
npm test -- src/ssh-project.real.test.ts -t 'bug #5658' --reporter=json --outputFile="$RUN_EVIDENCE/ssh-stop.json"
expect_vitest_passes "$RUN_EVIDENCE/ssh-stop.json" 1 'bug #5658'
cd "$fixture/source/desktop/ui"
install_js
npm test -- src/SshProjectDialog.test.tsx -t 'bug #5658' --reporter=json --outputFile="$RUN_EVIDENCE/ssh-dialog.json"
expect_vitest_passes "$RUN_EVIDENCE/ssh-dialog.json" 2 'bug #5658'
finish_run
