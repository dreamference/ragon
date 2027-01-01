#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3
# covers: Admin's update answers with every warning that ragon update gave, each once, and with its last line; ragon is a stand-in.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6960 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
prepare_run_python
run_pytest 2 tests/test_admin_update_power_errors.py -k 'every_warning'
finish_run
