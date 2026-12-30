#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=platform-specific kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4759 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

prepare_run_python || exit 1
cd "$RUN_REPO"
run_pytest 1 tests/test_release_install.py::test_failed_apt_simulation_does_not_report_no_system_updates
finish_run
