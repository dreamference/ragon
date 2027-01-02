#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux scope=shared tools=npm,python3.11
# covers: terminal first sign-in by password, one-time code, API key and company account
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7290 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
require_kit
export RAGON_E2E_RAGON
RAGON_E2E_RAGON=$(linux_launcher)
copy_source desktop/electron dreamference ragon-rs/web scripts tests pyproject.toml
prepare_run_python pexpect==4.9.0 pyte==0.8.2
export RAGON_E2E_REQUIRE=1
export RAGON_E2E_PLAYWRIGHT_DIR="$fixture/source/desktop/electron"
export PLAYWRIGHT_BROWSERS_PATH="$fixture/browsers"
cd "$RAGON_E2E_PLAYWRIGHT_DIR"
npm ci --ignore-scripts 2>&1 | tee "$RUN_EVIDENCE/npm.log"
node_modules/.bin/playwright install chromium 2>&1 | tee "$RUN_EVIDENCE/browser.log"
cd "$fixture/source"
run_pytest 6 tests/test_first_sign_in_terminal.py
finish_run
