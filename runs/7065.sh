#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7065 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
if ! "$RUN_PYTHON" -c 'import pytest, yaml, dreamference.cli'; then
    prepare_run_python
fi
test_file=tests/test_service_port_conflicts.py
run_pytest 18 \
    "$test_file::test_late_gate_fixture_rejects_an_occupied_engine_port" \
    tests/test_api_sidecars.py::test_the_embedding_folder_imports_without_the_rest_of_ragon \
    tests/test_api_sidecars.py::test_the_embedding_folder_alone_names_an_occupied_port \
    "$test_file::test_winsock_exclusive_port_reports_recovery_advice" \
    "$test_file::test_advisor_setup_with_occupied_cluster_link" \
    "$test_file::test_explicit_gate_teardown_preserves_shared_units" \
    "$test_file::test_diffusion_manager_with_occupied_port" \
    "$test_file::test_failed_inspect_does_not_remove_running_sidecar" \
    "$test_file::test_late_gate_bind_failure_leaves_existing_shared_units_enabled[late-bind]"
finish_run
