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
"$python" -m pytest -q -p no:cacheprovider tests/test_swe_bench_coverage_harness.py::test_download_repairs_corrupt_cached_metadata tests/test_swe_bench_coverage_harness.py::test_download_keeps_cached_metadata_if_its_replacement_write_fails || result=FAIL
echo "RUN-RESULT issue=6897 result=$result platform=$platform head=$head needs=none"
[ "$result" = PASS ]
