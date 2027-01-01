#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=npm,node
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5158 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
# No desktop/ui: run scripts that copy these two alone load the same module.
copy_source desktop/electron desktop/shared
cd "$fixture/source/desktop/electron"
npm ci --ignore-scripts --no-audit --no-fund > "$RUN_EVIDENCE/npm.log" 2>&1 ||
    { tail -n 25 "$RUN_EVIDENCE/npm.log"; exit 1; }
npm test -- src/real-ragon-selection.test.ts --reporter=json --outputFile="$RUN_EVIDENCE/5158.json"
expect_vitest_passes "$RUN_EVIDENCE/5158.json" 6
# The hosted Stop/Revert step loads these helpers through Playwright, as CommonJS (#4715, #5158).
RAGON_REAL_E2E=1 npx --no-install playwright test -c e2e/playwright.config.ts --list \
    real-work-stop-revert.e2e.ts 2>&1 | tee "$RUN_EVIDENCE/collect.log"
finish_run
