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
"$python" -m pytest -q -p no:cacheprovider tests/test_swe_bench_cov2_shard_merge.py::test_shards_with_different_runtime_hashes_are_refused || result=FAIL
echo "RUN-RESULT issue=6883 result=$result platform=$platform head=$head needs=none"
[ "$result" = PASS ]
