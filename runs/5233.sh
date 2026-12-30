#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
# covers: The developer load tests and the live messenger tests in one process, in both orders.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5233 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
cd "$RUN_REPO"
first=tests/test_developer_load.py::test_three_power_windows_and_raw_receipts
second=tests/test_messenger_live.py::test_the_nightly_units_run_the_checkout_at_six_utc
run_pytest 2 "$second" "$first"
run_pytest 2 "$first" "$second"
finish_run
