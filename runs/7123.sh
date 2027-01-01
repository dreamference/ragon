#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=git,python3.11
# covers: A gate that is replaced alone reports its own version; a model start at that moment keeps its build and seats, and failed or overlapping replacements keep the running gate's version. Bad metadata falls back to the model start.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 7123 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python tzlocal || exit 1
copy_source dreamference tests ragon-rs/tests/fixtures pyproject.toml || exit 1
cd "$fixture/source"
run_pytest 37 \
    tests/test_node_report.py::test_a_node_names_the_version_of_a_gate_that_was_replaced_alone \
    tests/test_node_pool_check.py::test_the_primary_compares_with_the_version_its_gate_runs \
    tests/test_group_endpoint_door_parts.py::test_a_pass_counts_only_for_what_the_primary_serves \
    tests/test_group_endpoint_door_parts.py::test_a_pass_counts_only_for_the_version_of_a_gate_that_was_replaced_alone \
    tests/test_model_gate.py::test_model_server_restart_uses_installed_server_lifecycle \
    tests/test_model_gate.py::test_a_model_start_during_a_gate_restart_keeps_its_build_and_seats \
    tests/test_model_gate.py::test_model_start_and_gate_restart_share_the_replacement_lock \
    tests/test_model_gate.py::test_start_without_a_gate_clears_its_version_only_after_removal \
    tests/test_model_gate.py::test_a_gate_whose_version_cannot_be_written_serves_on \
    tests/test_model_gate.py::test_a_gate_that_did_not_start_leaves_no_version \
    tests/test_model_gate.py::test_a_gate_that_cannot_be_removed_keeps_its_version \
    tests/test_model_gate.py::test_a_failed_gate_replacement_keeps_a_concurrent_successful_gates_version \
    tests/test_node_report.py::test_a_node_ignores_a_non_string_gate_version \
    tests/test_node_pool_check.py::test_the_pool_ignores_a_non_string_gate_version \
    tests/test_group_endpoint_door_parts.py::test_the_door_ignores_a_non_string_gate_version
finish_run
