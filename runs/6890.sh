#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,spark scope=shared tools=bwrap,systemd-run,ip,node,npm,python3.11
# Issue #6890: a node stops, starts again and loses its primary, and its people stay signed in.
# The kit's ragon and app-server against the real accounts service and gate on loopback; `ragon-admin server start` and
# `server stop` under a systemd user manager of their own, in a network and process namespace of their own.
# A browser at the secondary's page goes on to the primary's in a third such namespace. The model is a stand-in, and so
# are Docker and the GPU of the two commands and the program that advertises the primary. Needs the network for pip and npm.
# RAGON_E2E_RAGON replaces the kit's ragon, RAGON_E2E_PLAYWRIGHT_DIR a fresh Playwright, RUN_PYTHON a Python with the
# test packages (RUN_PYTHON_READY=1).
# covers: sign-in at a secondary, its browser handed on, its primary away and back, the unit stopped and started, two people after a restart.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6890 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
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
run_pytest 5 tests/test_accounts_restart_and_outage.py tests/test_accounts_service_unit.py \
    tests/test_secondary_page_browser.py
finish_run
