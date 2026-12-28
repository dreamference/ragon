#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux scope=shared kit=none
# covers: the Python tests' part of the release build's test step: a pin through the primary's door, and
# node push on a real sshd in a container (needs Docker).
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5089 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
prepare_run_python
export RAGON_SSHD_CONTAINER_TESTS=1 RAGON_REQUIRE_SSHD_CONTAINER=1
push=tests/test_node_pairing.py::test_node_push_with
run_pytest 4 \
    tests/test_primary_door.py::test_node_primary_pins_a_primary_whose_model_port_is_closed \
    "${push}_a_one_time_password_is_interrupted_and_retried_on_a_real_sshd" \
    "${push}_an_existing_key_on_a_real_sshd_leaves_only_the_locked_key_added"
finish_run
