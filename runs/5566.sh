#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,pytest,node,c++
# P7's wheel and addon policies with an offline wheelhouse and npm tarballs.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5566 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
run_pytest 6 tests/test_binary_only_installs.py
finish_run
