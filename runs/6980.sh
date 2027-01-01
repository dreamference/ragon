#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=platform-specific tools=python3.11
# covers: A secondary's server start migrates its user bridges; provisioning disables its Signal units, says and keeps where each bridge runs now, and fails when one was not stopped.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6980 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
cd "$RUN_REPO"
prepare_run_python
run_pytest 45 --runxfail \
    tests/test_secondary_bridge_migration.py \
    tests/test_matrix_homeserver.py::test_stop_and_remove_say_when_tailscale_does_not_confirm \
    tests/test_matrix_homeserver.py::test_stop_succeeds_where_the_overlay_unit_was_never_written \
    tests/test_matrix_homeserver.py::test_stop_reports_an_overlay_disable_error \
    tests/test_cli_controller_server_start.py::test_a_started_secondary_keeps_no_phone_bridge \
    tests/test_node_role_provisioner.py::test_a_provisioned_secondary_keeps_no_signal_bridge
finish_run
