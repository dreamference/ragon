#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=python3.11
# covers: two runs writing the morning report at once each keep their own complete report.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4836 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source contracts dreamference scripts tests install.sh
prepare_run_python || exit 1
cd "$fixture/source"
PYTHONPATH="$PWD" python3 -m pytest -q -p no:cacheprovider --basetemp="$fixture/pytest" \
    tests/test_night_shift.py::test_overlapping_runs_preserve_both_morning_reports 2>&1 | tee "$RUN_EVIDENCE/pytest.log"
grep -Eq '^2 passed(, [0-9]+ warnings?)? in ' "$RUN_EVIDENCE/pytest.log" || exit 1
finish_run
