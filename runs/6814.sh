#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=python3.11
# covers: the number of cases runs/5129.sh expects is the number its selection holds.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6814 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

prepare_run_python || exit 1
cd "$RUN_REPO"
run_pytest 1 tests/test_run_5129_count.py
finish_run
