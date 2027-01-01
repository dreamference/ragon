#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,spark,mac scope=shared tools=node,npm,python3.11
# Issue #6888: a first sign-in in the built terminal by password, one-time code, API key and company account.
# The kit's ragon on a pseudo terminal with an empty home, against the real accounts service, gate and web server on
# loopback; the model and the company's sign-in provider are stand-ins. Needs the network for pip and npm.
# RAGON_E2E_RAGON replaces the kit's ragon, RAGON_E2E_PLAYWRIGHT_DIR a fresh Playwright, RUN_PYTHON a Python with the
# test packages (RUN_PYTHON_READY=1).
# covers: fingerprint, sign-in, storage, restart, a question through the gate, a denied, an expired and a revoked one.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6888 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
if [[ -z ${RAGON_E2E_RAGON:-} ]]; then
    require_kit
    if [[ $RUN_PLATFORM == mac ]]; then RAGON_E2E_RAGON=$RUN_KIT/bin/ragon; else RAGON_E2E_RAGON=$(linux_launcher); fi
fi
if [[ ${RUN_PYTHON_READY:-} == 1 ]]; then select_run_python; else prepare_run_python pexpect==4.9.0 pyte==0.8.2; fi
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
system=linux
if [[ $RUN_PLATFORM == mac ]]; then system=mac; fi
source "$RUN_REPO/runs/apart.bash"
"${apart[@]}" "$RUN_PYTHON" "$RUN_REPO/runs/5886.py" \
    "terminal-password-$system" "terminal-code-$system" "terminal-key-$system" "terminal-company-$system" \
    2>&1 | tee "$RUN_EVIDENCE/rows.log"
finish_run
