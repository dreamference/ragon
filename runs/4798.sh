#!/usr/bin/env bash
# est_minutes=1 needs=none
set -uo pipefail
result=FAIL
finish() {
    printf 'RUN-RESULT issue=4798 result=%s platform=%s head=%s needs=none\n' \
        "$result" "$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)" "$(git rev-parse HEAD 2>/dev/null)"
}
trap finish EXIT
cd "$(dirname "$0")/.." || exit 1
python=${PYTHON:-.venv/bin/python}
[[ -x $python || $python != */* ]] || python=python3
out=$(PYTEST_ADDOPTS= "$python" -m pytest -q -p no:cacheprovider \
    tests/test_conftest_guards.py::test_windows_simulation_rejects_posix_import_during_collection 2>&1)
status=$?
printf '%s\n' "$out"
if [[ $status == 0 ]] && grep -q '^1 passed in ' <<<"$out"; then
    result=PASS
    exit 0
fi
exit 1
