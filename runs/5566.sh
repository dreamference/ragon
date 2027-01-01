#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,pytest
# P7's Python wheel policy, with an offline test wheelhouse and disposable interpreters.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5566 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
run_pytest 2 tests/test_binary_only_installs.py
finish_run
