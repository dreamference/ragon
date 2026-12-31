#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4840 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 7 \
    tests/test_night_shift_migrate.py::test_documented_default_window_matches_linux_night_status \
    tests/test_night_shift_migrate.py::test_legacy_enable_preserves_its_saved_window \
    tests/test_night_shift_migrate.py::test_enable_persists_the_effective_automation_window_and_keeps_best_of
finish_run
