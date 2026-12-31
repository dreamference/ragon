#!/bin/bash
# Run script: the line a model server's start prints holds the engine's key back (#6771).
# est_minutes=1 needs=none
# The test drives the real start with every command to the machine answered in the test: no Docker,
# no model, no network.
#   bash runs/6771.sh      RUN_PYTHON or PYTHON names a Python that has pytest; without one the
#                          checkout's own .venv is used, else python3
set -u
cd "$(dirname "$0")/.." || exit 1
platform="$(uname -s | tr '[:upper:]' '[:lower:]')"
[ "$platform" = darwin ] && platform=mac
head="$(git rev-parse HEAD 2>/dev/null || echo "${RAGON_RUN_HEAD:-unknown}")"
runner="${RUN_PYTHON:-${PYTHON:-}}"
[ -n "$runner" ] || { [ -x .venv/bin/python ] && runner=.venv/bin/python || runner=python3; }
result=PASS
log="$("$runner" -m pytest tests/test_vllm_server_review.py -q -p no:cacheprovider \
    -k start_line_holds_back 2>&1)" || result=FAIL
printf '%s\n' "$log" | tail -n 20
# Both engines' cases, so a test that is gone or renamed cannot pass unnoticed.
case "$log" in *"2 passed"*) ;; *) result=FAIL ;; esac
echo "RUN-RESULT issue=6771 result=$result platform=$platform head=$head needs=none"
[ "$result" = PASS ]
