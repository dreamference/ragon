#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=pytest,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6214 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"${RUN_PYTHON:-python3}" -m pytest -q -p no:cacheprovider --basetemp "$fixture/tests" \
    tests/test_night_shift.py::test_a_staging_error_fails_before_acceptance_and_keeps_edits
finish_run
