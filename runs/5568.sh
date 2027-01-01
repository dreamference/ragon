#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5568 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, rich, pydantic' >/dev/null 2>&1; then
    prepare_run_python
fi
cd "$RUN_REPO"
run_pytest 27 tests/test_benchmark_counters.py \
    tests/test_model_gate_claude.py::test_messages_counters_record_the_local_outcome \
    tests/test_model_gate_claude_stream.py::test_a_client_that_leaves_a_stream_ends_the_engines_request \
    tests/test_front_door_gate.py::test_messages_counters_record_the_routed_outcome \
    tests/test_front_door_gate.py::test_messages_counters_record_a_routed_disconnect
finish_run
