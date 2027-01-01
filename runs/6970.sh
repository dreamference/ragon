#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark scope=shared kit=release tools=node,npm,python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6970 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_kit
export RAGON_E2E_RAGON RAGON_E2E_PLAYWRIGHT_DIR RAGON_E2E_REQUIRE=1
RAGON_E2E_RAGON=$(linux_launcher)
copy_source desktop/electron/package.json desktop/electron/package-lock.json
RAGON_E2E_PLAYWRIGHT_DIR=$fixture/source/desktop/electron
export PLAYWRIGHT_BROWSERS_PATH="${PLAYWRIGHT_BROWSERS_PATH:-$fixture/browsers}"
(
    cd "$RAGON_E2E_PLAYWRIGHT_DIR"
    install_js
    node_modules/.bin/playwright install chromium
) >"$RUN_EVIDENCE/playwright.log" 2>&1
cd "$RUN_REPO"
run_pytest 1 tests/test_admin_pages_browser.py::test_the_backups_forge_and_sidecars_panes_show_what_the_node_holds
finish_run
