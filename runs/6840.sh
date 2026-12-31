#!/usr/bin/env bash
# Tracker #6840: a refused node.reboot or node.shutdown leaves no expected reboot on the node.
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6840 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 6 \
    tests/test_admin_update_power_errors.py::test_a_refused_power_request_leaves_no_expected_reboot
finish_run
