#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5695 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if ! "${RUN_PYTHON:-python3}" -c 'import pytest, requests, tokenizers'; then
    prepare_run_python 'tokenizers==0.23.3'
fi
cd "$RUN_REPO"
run_pytest 2 \
    tests/test_advisor_quality_spark.py::test_a_lost_network \
    tests/test_front_door_gate.py::test_a_node_killed_in_the_middle_of_a_request_is_replaced_and_the_other_is_named
finish_run
