#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=platform-specific kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6056 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
if ! "$RUN_PYTHON" -c 'import pytest, dreamference.cli.dreamference_cli_controller'; then
    prepare_run_python
fi
run_pytest 2 tests/test_server_start_ready.py::test_authenticated_start_reports_ready
finish_run
