#!/bin/bash
# Run script: a benchmark result names its form, and two forms are never compared unnoticed.
# est_minutes=3 needs=none
# The tests drive the real verdict and compare scripts on runs they write: no model, no network.
#   bash runs/5427.sh      PYTHON names the interpreter (default: the checkout's .venv, else python3)
set -u
cd "$(dirname "$0")/.." || exit 1
python="${PYTHON:-.venv/bin/python}"
[ -x "$python" ] || python=python3
platform="$(uname -s | tr '[:upper:]' '[:lower:]')"
[ "$platform" = darwin ] && platform=mac
head="$(git rev-parse HEAD 2>/dev/null || echo "${RAGON_RUN_HEAD:-unknown}")"
result=PASS
log="$("$python" -m pytest tests/test_swe_bench_verdict.py tests/test_swe_bench.py tests/test_weekly_prerelease.py \
    -q -p no:cacheprovider -k 'form or unlike or merge' 2>&1)" || result=FAIL
printf '%s\n' "$log" | tail -n 20
echo "RUN-RESULT issue=5427 result=$result platform=$platform head=$head needs=none"
[ "$result" = PASS ]
