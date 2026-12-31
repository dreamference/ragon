#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none
# covers: a second port's start that fails leaves the accounts and web services of the gate that runs; the last gate still stops them.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5479 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python 'tzlocal>=5.0' || exit 1
copy_source . || exit 1
cd "$fixture/source"
run_pytest 8 \
    tests/test_service_port_conflicts.py::test_late_gate_bind_failure_leaves_existing_shared_units_enabled \
    tests/test_service_port_conflicts.py::test_a_failed_start_stops_shared_units_only_as_the_last_gate \
    tests/test_server_start_refusals.py::test_an_abandoned_launch_disarms_the_watchdog_and_takes_the_gate_down \
    tests/test_server_start_refusals.py::test_a_gate_that_cannot_be_reached_does_not_hide_the_launchs_own_error
finish_run
