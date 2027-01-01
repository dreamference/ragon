#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=platform-specific tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 7000 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux
cd "$RUN_REPO"
prepare_run_python
run_pytest 6 tests/test_admin_forced_power.py::test_undone_update_reports_a_service_that_did_not_restart \
  tests/test_admin_forced_power.py::test_a_restarted_service_counts_only_when_the_same_process_stays_up
finish_run
