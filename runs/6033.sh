#!/usr/bin/env bash
# est_minutes=2
# The gate loads an adapter again into an engine that restarted without it.
# No model, engine or container is started. Needs the development Python environment.
set -euo pipefail

cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
work=$(mktemp -d)
finish() {
    local status=$? result=FAIL
    if (( status == 0 )); then result=PASS; fi
    rm -rf -- "$work"
    echo "RUN-RESULT issue=6033 result=$result platform=$platform head=$head needs=none"
    if (( status != 0 )); then exit 1; fi
}
trap finish EXIT

python -m pytest -q -rA --basetemp "$work/pytest" \
    tests/test_adapter_serving.py \
    tests/test_model_gate_adapter_branches.py | tee "$work/pytest.log"

# A skipped, renamed or expected-to-fail test is no proof.
for name in \
    test_engine_restart_reloads_on_demand_adapter \
    test_after_an_engine_restart_room_is_made_from_what_the_new_engine_holds \
    test_an_adapter_the_restarted_engine_was_given_is_not_loaded_again \
    test_an_adapter_is_not_sent_to_an_engine_that_does_not_say_what_it_holds \
    test_a_loaded_adapter_does_not_wait_behind_another_adapters_load \
    test_concurrent_first_requests_for_an_adapter_wait_on_one_load; do
    grep -Eq "^PASSED .*::$name(\[|$)" "$work/pytest.log" || { echo "did not pass: $name"; exit 1; }
done
