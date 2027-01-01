#!/usr/bin/env bash
# Packaged Work against a real launcher, sandboxed Chromium and a local model fixture.
# est_minutes=6 needs=none platform=linux scope=shared kit=required tools=node,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7158 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
require_kit
: "${RAGON_BROWSER_EXECUTABLE:?point to the verified Chromium executable}"
[[ $RAGON_BROWSER_EXECUTABLE == /* && -x $RAGON_BROWSER_EXECUTABLE ]]
export RAGON_BROWSER_EXECUTABLE RAGON_GATE_APP
RAGON_GATE_APP=$(linux_app)
unset RAGON_E2E_APP_ARGS
prepare_linux_desktop_runtime "$RAGON_GATE_APP"
copy_source desktop/electron/e2e desktop/electron/app.json desktop/electron/src/data-folder.ts \
    desktop/electron/package.json desktop/electron/package-lock.json
cd "$fixture/source/desktop/electron"
install_js > "$RUN_EVIDENCE/electron-deps.log" 2>&1
RAGON_REAL_E2E=1 run_playwright work-browser 1 'real-app-browser-receipts\.e2e\.ts$' --grep '#7158'
finish_run
