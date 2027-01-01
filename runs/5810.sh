#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux scope=shared kit=none tools=npm,xvfb-run
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5810 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source desktop ragon-rs/web
cd "$fixture/source/desktop/ui"
install_js >"$RUN_EVIDENCE/npm.log" 2>&1
npm test -- src/FileTree.test.tsx src/DeskView.test.tsx -t '#5810' \
    --reporter=json --outputFile="$RUN_EVIDENCE/tree.json"
expect_vitest_passes "$RUN_EVIDENCE/tree.json" 2 '#5810'

cd ../electron
npm ci --ignore-scripts --no-audit --no-fund >>"$RUN_EVIDENCE/npm.log" 2>&1
npm run package >"$RUN_EVIDENCE/package.log" 2>&1
xvfb-run -a npm run e2e -- '(^|/)app\.e2e\.ts$' -g '#5810' 2>&1 | tee "$RUN_EVIDENCE/window.log"
expect_playwright_passes "$RUN_EVIDENCE/window.log" 1

cd "$RUN_REPO"
if [[ -z ${RUN_PYTHON:-} ]]; then
    prepare_run_python
fi
export RAGON_REQUIRE_CHROME=1
run_pytest 1 tests/test_site_next_menus.py::test_terminal_keys_follow_the_arabic_tab_strip
finish_run
