#!/bin/bash
# Run script for tracker #6280: a failed OS update says the model server is stopped.
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none
# The real function against stand-in machines and plugs: no model, no GPU, no network.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6280 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
run_pytest 3 "tests/test_fleet_provision.py::test_a_failed_os_update_does_not_leave_the_server_stopped_silently" \
    "tests/test_fleet_provision.py::test_a_refused_server_stop_is_not_reported_as_stopped" \
    "tests/test_fleet_provision.py::test_the_recovery_command_goes_to_the_address_the_update_logged_in_to"
finish_run
