#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,spark scope=shared tools=node,npm,python3.11
# Issue #6892: a node without accounts, and one whose accounts service is away, in terminal, browser and phone chat.
# The kit's ragon, web server and Telegram bridge against the real gate and accounts service on loopback; the model and
# Telegram's servers are stand-ins. Needs the network for pip and npm.
# RAGON_E2E_RAGON replaces the kit's ragon, RAGON_E2E_PLAYWRIGHT_DIR a fresh Playwright, RUN_PYTHON a Python with the
# test packages (RUN_PYTHON_READY=1).
# covers: status, a question and a pairing without accounts, the sign-in page with the service away and back.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6892 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
if [[ -z ${RAGON_E2E_RAGON:-} ]]; then
    require_kit
    RAGON_E2E_RAGON=$(linux_launcher)
fi
if [[ ${RUN_PYTHON_READY:-} == 1 ]]; then select_run_python; else prepare_run_python; fi
if [[ -z ${RAGON_E2E_PLAYWRIGHT_DIR:-} ]]; then
    RAGON_E2E_PLAYWRIGHT_DIR=$fixture/playwright
    npm install --ignore-scripts --prefix "$RAGON_E2E_PLAYWRIGHT_DIR" playwright@1.63.0 2>&1 | tee "$RUN_EVIDENCE/npm.log"
    export PLAYWRIGHT_BROWSERS_PATH="$fixture/browsers"
    "$RAGON_E2E_PLAYWRIGHT_DIR/node_modules/.bin/playwright" install chromium 2>&1 | tee -a "$RUN_EVIDENCE/npm.log"
else
    # The tests have a home of their own.
    export PLAYWRIGHT_BROWSERS_PATH="${PLAYWRIGHT_BROWSERS_PATH:-$HOME/.cache/ms-playwright}"
fi
export RAGON_E2E_RAGON RAGON_E2E_PLAYWRIGHT_DIR
"$RAGON_E2E_RAGON" --version < /dev/null | tee "$RUN_EVIDENCE/version.log"
export RAGON_E2E_REQUIRE=1
run_pytest 4 tests/test_node_without_accounts.py
finish_run
