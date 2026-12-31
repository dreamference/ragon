#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,git
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6674 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python || exit 1
run_pytest 3 \
    tests/test_forge_restore.py::test_a_restored_forge_that_starts_late_is_the_forge_with_its_timers \
    tests/test_forge_restore.py::test_a_restore_that_cannot_write_its_settings_puts_the_node_back
finish_run
