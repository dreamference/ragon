#!/bin/bash
# est_minutes=1 needs=none
set -u
cd "$(dirname "$0")/.." || exit 1
python="${PYTHON:-.venv/bin/python}"
[ -x "$python" ] || python=python3
platform="$(uname -s | tr '[:upper:]' '[:lower:]')"
[ "$platform" != darwin ] || platform=mac
head="$(git rev-parse HEAD 2>/dev/null || echo "${RAGON_RUN_HEAD:-unknown}")"
result=PASS
"$python" -m pytest -q -p no:cacheprovider \
    tests/test_swe_bench_coverage_runner.py::test_until_preserves_an_absolute_deadline_past_the_next_clock_time \
    tests/test_swe_bench_coverage_runner.py::test_a_unit_goes_on_starting_until_a_last_start_that_is_a_day_ahead || result=FAIL
echo "RUN-RESULT issue=6513 result=$result platform=$platform head=$head needs=none"
[ "$result" = PASS ]
