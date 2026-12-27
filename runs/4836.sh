#!/usr/bin/env bash
# est_minutes=1
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
result=FAIL
status=1
python=python3
if [[ -x .venv/bin/python ]]; then
    python=.venv/bin/python
fi
if "$python" -m pytest -q tests/test_night_shift.py::test_overlapping_runs_preserve_both_morning_reports; then
    result=PASS
    status=0
fi
printf 'RUN-RESULT issue=4836 result=%s platform=%s head=%s needs=none\n' \
    "$result" "${RUN_PLATFORM:-$(uname -s)}" "$head"
exit "$status"
