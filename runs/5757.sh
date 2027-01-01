#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux scope=shared kit=none tools=npm,xvfb-run
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5757 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source desktop ragon-rs/web
cd "$fixture/source/desktop/ui"
install_js > "$RUN_EVIDENCE/npm-ui.log" 2>&1
cd "$fixture/source/desktop/electron"
npm ci --ignore-scripts --no-audit --no-fund > "$RUN_EVIDENCE/npm-electron.log" 2>&1
npm run package > "$RUN_EVIDENCE/package.log" 2>&1
xvfb-run -a npm run e2e -- backlog-21 -g 'bug #5757' > "$RUN_EVIDENCE/e2e.log" 2>&1
expect_playwright_passes "$RUN_EVIDENCE/e2e.log" 1
finish_run
