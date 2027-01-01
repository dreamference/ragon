#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,pytest,python3.11
# The Ask training data holds no evaluation question and nothing of a user. Training, signing, the switch
# ask_adapter and the floor rows of #4985 are not covered.
set -euo pipefail
export RUN_PYTHON="${RUN_PYTHON:-${RAGON_RUN_PYTHON:-python3}}"
export PYTHONDONTWRITEBYTECODE=1
source "${RUN_REPO:?}/runs/common.bash"
start_run 4985 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

cd "$RUN_REPO"
run_pytest 8 tests/test_ask_adapter_data.py
finish_run
