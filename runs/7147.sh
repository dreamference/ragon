#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,spark scope=shared tools=bwrap,node,npm,python3.11
# Phone worker registration and truthful fallback when a delivery provider rejects the subscription.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7147 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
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
# Chromium and the test node communicate over loopback. A synthetic subscription can never reach a provider.
# Give the isolated app-server a loopback-only localhost mapping.
printf '127.0.0.1 localhost\n::1 localhost\n' > "$fixture/hosts"
export fixture RUN_PYTHON RUN_EVIDENCE
export -f run_pytest
bwrap --unshare-net --bind / / --dev /dev --proc /proc --ro-bind "$fixture/hosts" /etc/hosts bash -c \
    'run_pytest 3 tests/test_phone_page_browser.py::test_notify_registers_the_real_phone_worker \
        tests/test_phone_page_browser.py::test_a_remembered_phone_subscription_registers_again_after_web_restarts'
bwrap --unshare-net --bind / / --dev /dev --proc /proc --ro-bind "$fixture/hosts" /etc/hosts "$RUN_PYTHON" -m pytest -q -rx \
    tests/test_phone_page_browser.py::test_notification_status_updates_when_the_open_phone_is_signed_out \
    2>&1 | tee "$RUN_EVIDENCE/expired-signin.log"
grep -Eq '(^| )1 xfailed( |,|$)' "$RUN_EVIDENCE/expired-signin.log"
finish_run
