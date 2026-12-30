#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5740 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux
cd "$RUN_REPO"
prepare_run_python tzlocal
run_pytest 4 tests/test_model_gate.py::test_model_server_restart_uses_installed_server_lifecycle
finish_run
