#!/usr/bin/env bash
# est_minutes=20 needs=model platform=linux scope=shared tools=node,npm,python3.11
# Needs the candidate desktop package for RUN_HEAD, and its resident ragon-engine HTTP port.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6896 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=model' || exit 1
require_linux || exit 1
require_kit || exit 1
: "${RAGON_E2E_ENGINE_PORT:?set the candidate engine loopback port}"
copy_source desktop dreamference ragon-rs/web
prepare_run_python
export RAGON_E2E_ACCOUNTS_PYTHON="$RUN_PYTHON"
export PYTHONPATH="$fixture/source"
prepare_linux_desktop
test -x "$(dirname "$RAGON_GATE_APP")/resources/ragon"
unset RAGON_BIN
export RAGON_REAL_E2E=1 RAGON_REQUIRE_REAL=1 RAGON_E2E_CANDIDATE_MODEL=1
run_playwright ask 2 'node-chat\.e2e\.ts$' --grep 'candidate model'
run_playwright restart 3 'real-app-restart\.e2e\.ts$'
run_playwright approvals 3 'real-gate-approval\.e2e\.ts$'
finish_run
