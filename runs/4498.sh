#!/usr/bin/env bash
# est_minutes=1
# The product-side checks use pytest's temporary service-manager fixtures.
set -eu
cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
platform=$(uname -s)
advisor=tests/test_advisor_command.py
result=FAIL
if python -m pytest -q \
    tests/test_ci_rust_test_coverage.py::test_windows_runs_the_native_stop_of_an_advisor_that_reads_nothing \
    "$advisor::test_windows_setup_names_the_services_account_only_once_it_is_registered" \
    "$advisor::test_windows_remove_without_the_service_deletes_the_key_and_ends_its_access" \
    "$advisor::test_windows_status_has_a_line_for_each_stage" \
    "$advisor::test_windows_status_believes_no_health_of_the_other_half" \
    "$advisor::test_windows_status_believes_no_health_from_before_a_restart"; then
    result=PASS
fi
printf 'RUN-RESULT issue=4498 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[[ $result == PASS ]]
