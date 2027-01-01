#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared tools=npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7172 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web
cd "$fixture/source/desktop/ui"
install_js > "$RUN_EVIDENCE/npm.log" 2>&1
npm test -- --maxWorkers=2 src/ProjectPage.test.tsx > "$RUN_EVIDENCE/tests.log" 2>&1
npm test -- --maxWorkers=2 src/AppChatCommands.test.tsx -t '#7172' >> "$RUN_EVIDENCE/tests.log" 2>&1
finish_run
