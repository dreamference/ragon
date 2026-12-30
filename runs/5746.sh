#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5746 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux
cd "$RUN_REPO"
prepare_run_python
run_pytest 1 tests/test_admin_update_power_error_paths.py::test_completed_legacy_rollback_restores_version_and_reports_running_unit
finish_run
