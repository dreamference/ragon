#!/usr/bin/env bash
# Tracker #6840: a refused node.reboot or node.shutdown leaves no expected reboot on the node.
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6840 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 15 \
    tests/test_admin_update_power_errors.py::test_a_refused_power_request_leaves_no_expected_reboot \
    tests/test_admin_update_power_errors.py::test_a_refused_power_request_keeps_what_another_process_records_beside_it \
    tests/test_admin_update_power_errors.py::test_a_refused_power_request_evicts_no_earlier_record \
    tests/test_admin_update_power_errors.py::test_two_power_requests_in_one_second_leave_one_record_when_one_is_refused \
    tests/test_admin_update_power_errors.py::test_a_refusal_is_answered_when_its_record_cannot_be_taken_back
finish_run
