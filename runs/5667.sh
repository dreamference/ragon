#!/usr/bin/env bash
# est_minutes=2 needs=none platform=mac scope=platform-specific kit=none tools=ssh-keygen
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5667 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
cd "$RUN_REPO"
run_pytest 2 tests/test_install_client_downgrade.py
finish_run
