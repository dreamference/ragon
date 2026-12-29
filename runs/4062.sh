#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux tools=npm,pytest,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4062 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux
require_kit || exit 1

copy_source contracts desktop dreamference ragon-rs/web scripts tests
cd "$fixture/source"
node ragon-rs/web/tests/phone_page.mjs ragon-rs/web/static/phone.js \
    2>&1 | tee "$RUN_EVIDENCE/phone.log"
grep -Fxq ok "$RUN_EVIDENCE/phone.log"
prepare_linux_desktop
prepare_scripted_desktop
run_playwright desktop-approval 3 'backlog-8\.e2e\.ts$'

export RAGON_E2E_RAGON RAGON_E2E_PLAYWRIGHT_DIR RAGON_E2E_REQUIRE=1
RAGON_E2E_RAGON=$(linux_launcher)
RAGON_E2E_PLAYWRIGHT_DIR=$PWD
export PLAYWRIGHT_BROWSERS_PATH="${PLAYWRIGHT_BROWSERS_PATH:-$HOME/.cache/ms-playwright}"
if ! node -e '
const fs = require("fs"), path = require("path"), { chromium } = require("playwright");
const exe = chromium.executablePath(), base = path.dirname(path.dirname(exe));
const rev = path.basename(base).replace(/^chromium-/, "");
const shell = path.join(path.dirname(base), `chromium_headless_shell-${rev}`);
process.exit(fs.existsSync(exe) && fs.existsSync(shell) ? 0 : 1);
'; then
    export PLAYWRIGHT_BROWSERS_PATH="$fixture/browsers"
    node_modules/.bin/playwright install chromium 2>&1 | tee "$RUN_EVIDENCE/playwright-browser.log"
fi
prepare_linux_desktop_runtime "$(node -e 'console.log(require("playwright").chromium.executablePath())')"
cd "$fixture/source"
suite=tests/test_phone_page_browser.py
run_pytest 2 \
    "$suite::test_an_approval_left_open_is_answered_once_after_the_phone_comes_back" \
    "$suite::test_a_stale_answer_does_not_settle_a_newer_request"
finish_run
