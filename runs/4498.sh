#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=python3.11
# The product-side checks use pytest's temporary service-manager fixtures.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4498 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

prepare_run_python || exit 1
cd "$RUN_REPO"
advisor=tests/test_advisor_command.py
run_pytest 24 \
    tests/test_ci_rust_test_coverage.py::test_windows_runs_the_native_stop_of_an_advisor_that_reads_nothing \
    "$advisor::test_windows_setup_names_the_services_account_only_once_it_is_registered" \
    "$advisor::test_windows_remove_without_the_service_deletes_the_key_and_ends_its_access" \
    "$advisor::test_windows_status_has_a_line_for_each_stage" \
    "$advisor::test_windows_status_believes_no_health_of_the_other_half" \
    "$advisor::test_windows_status_believes_no_health_from_before_a_restart"
finish_run
