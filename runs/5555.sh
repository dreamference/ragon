#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5555 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
if ! "${RUN_PYTHON:-python3}" -c 'import pytest, dreamference.cli' >/dev/null 2>&1; then
    prepare_run_python || exit 1
fi
cd "$RUN_REPO"
run_pytest 1 tests/test_egress_audit.py::test_json_help_lists_every_supported_session_suffix
finish_run
