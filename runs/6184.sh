#!/usr/bin/env bash
# est_minutes=3
# needs=none
set -uo pipefail

platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
head=unknown
issue=6184
finish() {
    status=$?
    result=FAIL
    if [[ "$status" == 0 ]]; then result=PASS; else status=1; fi
    printf 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none\n' \
        "$issue" "$result" "$platform" "$head"
    exit "$status"
}
trap finish EXIT
set -e
cd "$(dirname "$0")/.."
head="$(git rev-parse HEAD)"
python_bin=${PYTHON:-.venv/bin/python}
if [[ ! -x "$python_bin" ]]; then python_bin="$(command -v python3)"; fi
"$python_bin" -m pytest -q -p no:cacheprovider \
    tests/test_swe_bench_text.py::test_fetch_refuses_a_dirty_or_foreign_tree
