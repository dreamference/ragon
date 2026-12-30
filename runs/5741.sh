#!/bin/bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5741 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
cd "$RUN_REPO"
prepare_run_python
run_pytest 2 \
    tests/test_release_install.py::test_existing_node_migrates_night_shift_after_scheduler_is_ready \
    tests/test_release_install.py::test_node_package_upgrade_runs_guarded_migration_after_installing_the_wheel
finish_run
