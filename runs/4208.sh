#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,python3.11
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
start_run 4208 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
cd "$RUN_REPO"
run_pytest 3 tests/test_adapters.py::test_adapter_command_reports_an_unreadable_installed_set
finish_run
