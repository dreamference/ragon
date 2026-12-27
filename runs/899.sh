#!/usr/bin/env bash
# est_minutes=10 needs=screen,two-nodes platform=mac scope=platform-specific
# covers: Packaged notice using an installed macOS node by direct address with discovery unavailable.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 899 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=screen,two-nodes' || exit 1
require_mac_session || exit 1
require_kit || exit 1
# The isolated fixture network has no discovery. The updated package must be its node's version.
[[ -n ${RAGON_RUN_UPDATE_NODE:-} && -x ${RAGON_RUN_UPDATED_APP:-} ]] || exit 1
RAGON_GATE_APP=$(mac_app) || exit 1
export RAGON_GATE_APP
copy_source desktop/electron runs/899.e2e.ts
cd "$fixture/source/desktop/electron"
install_js > "$RUN_EVIDENCE/electron-deps.log" 2>&1
cp ../../runs/899.e2e.ts e2e/issue-899.e2e.ts
node_modules/.bin/playwright test -c e2e/playwright.config.ts 'issue-899\.e2e\.ts$' \
    --workers=1 --retries=0 --trace=off --reporter=list --output="$fixture/artifacts" > "$RUN_EVIDENCE/notice.log" 2>&1
expect_playwright_passes "$RUN_EVIDENCE/notice.log" 1 || exit 1
finish_run
