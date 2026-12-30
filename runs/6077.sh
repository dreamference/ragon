#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=pytest,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6077 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"${RUN_PYTHON:-python3}" -m pytest -q -p no:cacheprovider --basetemp "$fixture/tests" \
    tests/test_night_shift.py::test_exec_error_after_writing_keeps_edits_without_reporting_done \
    tests/test_night_shift.py::test_best_of_preserves_failed_exec_edits_without_ranking_them
finish_run
