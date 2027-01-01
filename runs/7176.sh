#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7176 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [[ -z ${RUN_PYTHON:-} ]]; then
    prepare_run_python
fi
cd "$RUN_REPO"
run_pytest 3 \
    tests/test_developer_load.py::test_a_turn_within_one_coarse_clock_tick_has_a_valid_receipt \
    tests/test_developer_load.py::test_curve_entrypoint_counts_every_turn_and_refuses_retry \
    tests/test_developer_load.py::test_three_power_windows_and_raw_receipts
finish_run
