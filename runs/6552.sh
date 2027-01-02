#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux kit=linux tools=node,npm,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6552 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
if [[ -z ${RAGON_E2E_RAGON:-} ]]; then
    require_kit
    RAGON_E2E_RAGON=$(linux_launcher)
fi
export RAGON_E2E_RAGON RAGON_E2E_REQUIRE=1
if [[ -z ${RAGON_E2E_PLAYWRIGHT_DIR:-} ]]; then
    copy_source desktop/electron/package.json desktop/electron/package-lock.json
    cd "$fixture/source/desktop/electron"
    install_js
    export PLAYWRIGHT_BROWSERS_PATH="$fixture/browsers"
    node_modules/.bin/playwright install chromium
    RAGON_E2E_PLAYWRIGHT_DIR=$PWD
fi
export RAGON_E2E_PLAYWRIGHT_DIR
cd "$RUN_REPO"
if [[ -z ${RUN_PROVISIONED_PYTHON:-} ]]; then
    prepare_run_python
fi
run_pytest 3 tests/test_settings_page_browser.py
finish_run
