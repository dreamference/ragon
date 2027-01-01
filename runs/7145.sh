#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark scope=shared tools=node,npm,python3.11
# Phone approvals over the public route, reconnection, sign-in and refused requests.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7145 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
node "$RUN_REPO/ragon-rs/web/tests/phone_page.mjs" "$RUN_REPO/ragon-rs/web/static/phone.js" |
    tee "$RUN_EVIDENCE/phone-page.log"
if [[ -z ${RAGON_E2E_RAGON:-} ]]; then
    require_kit
    RAGON_E2E_RAGON=$(linux_launcher)
fi
if [[ ${RUN_PYTHON_READY:-} == 1 ]]; then
    select_run_python
else
    prepare_run_python
fi
if [[ -z ${RAGON_E2E_PLAYWRIGHT_DIR:-} ]]; then
    RAGON_E2E_PLAYWRIGHT_DIR=$fixture/playwright
    export PLAYWRIGHT_BROWSERS_PATH=$fixture/browsers
    npm install --prefix "$RAGON_E2E_PLAYWRIGHT_DIR" playwright@1.63.0
    "$RAGON_E2E_PLAYWRIGHT_DIR/node_modules/.bin/playwright" install chromium
else
    export PLAYWRIGHT_BROWSERS_PATH="${PLAYWRIGHT_BROWSERS_PATH:-$HOME/.cache/ms-playwright}"
fi
export RAGON_E2E_RAGON RAGON_E2E_PLAYWRIGHT_DIR RAGON_E2E_REQUIRE=1
cd "$RUN_REPO"
run_pytest 3 \
    tests/test_phone_page_browser.py::test_a_reset_account_can_open_its_session_from_a_phone \
    tests/test_phone_page_browser.py::test_a_public_phone_can_approve_a_turn_and_read_the_answer \
    tests/test_phone_page_browser.py::test_a_public_phone_reloads_after_a_web_restart_without_a_stale_approval
"$RUN_PYTHON" -m pytest -q -rx \
    tests/test_phone_page_browser.py::test_a_failed_turn_shows_its_model_error \
    2>&1 | tee "$RUN_EVIDENCE/failed-turn.log"
grep -Eq '(^| )1 xfailed( |,|$)' "$RUN_EVIDENCE/failed-turn.log"
finish_run
