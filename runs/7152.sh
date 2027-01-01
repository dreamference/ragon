#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark scope=shared tools=python3.11,pytest,docker,git,node,npm
# covers: A second client clones and pushes through the candidate's Forgejo URL.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 7152 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux
require_kit
export RAGON_E2E_RAGON RAGON_E2E_PLAYWRIGHT_DIR RAGON_E2E_REQUIRE=1
export RAGON_FORGE_CONTAINER_TESTS=1 RAGON_RELEASE_GATE=1
RAGON_E2E_RAGON=$(linux_launcher)

copy_source contracts desktop/electron dreamference scripts tests
cd "$fixture/source/desktop/electron"
if [[ -z ${RAGON_E2E_PLAYWRIGHT_DIR:-} ]]; then
    install_js 2>&1 | tee "$RUN_EVIDENCE/playwright-deps.log"
    RAGON_E2E_PLAYWRIGHT_DIR=$PWD
    export PLAYWRIGHT_BROWSERS_PATH="$fixture/browsers"
    node_modules/.bin/playwright install chromium 2>&1 | tee "$RUN_EVIDENCE/chromium.log"
fi

cd "$fixture/source"
run_pytest 1 tests/test_forge_signin_browser.py::test_a_second_client_clones_and_pushes_through_the_forge_url
finish_run
