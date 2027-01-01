#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7062 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

cd "$RUN_REPO"
if ! "${RUN_PYTHON:-python3}" -c 'import pytest, dreamference.vllm_server'; then
    prepare_run_python
fi
tests=tests/test_service_port_conflicts.py
run_pytest 31 "$tests::test_explicit_gate_teardown_preserves_shared_units" \
    "$tests::test_ending_a_gate_keeps_the_units_of_one_being_replaced" \
    "$tests::test_a_slow_gate_listing_does_not_keep_another_gate_from_ending" \
    "$tests::test_a_start_that_waits_for_the_gates_does_not_keep_another_gate_from_ending" \
    "$tests::test_a_failed_start_stops_shared_units_only_as_the_last_gate" \
    "$tests::test_a_gate_that_docker_did_not_end_keeps_the_shared_units"
finish_run
