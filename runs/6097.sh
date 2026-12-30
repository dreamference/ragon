#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,mac scope=shared kit=none tools=npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6097 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web/policy.json ragon-rs/web/static/design.css
cd "$fixture/source/desktop/ui"
install_js > "$RUN_EVIDENCE/npm-ui.log" 2>&1
cd ../electron
install_js > "$RUN_EVIDENCE/npm-electron.log" 2>&1
if [[ -z ${CHROMIUM_EXECUTABLE:-} ]]; then
    npx --no-install playwright install chromium > "$RUN_EVIDENCE/chromium.log" 2>&1
fi
npx --no-install playwright test -c e2e/web-work.config.ts --grep '#6097' \
    2>&1 | tee "$RUN_EVIDENCE/browser.log"
expect_playwright_passes "$RUN_EVIDENCE/browser.log" 1
finish_run
