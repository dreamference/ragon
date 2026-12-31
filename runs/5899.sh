#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5899 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
copy_source dreamference tests ragon-rs/tests/fixtures/node_key_lines.json
prepare_run_python Pillow 'tzlocal>=5.0'
cd "$fixture/source"
run_pytest 3 --runxfail \
    tests/test_model_gate_claude.py::test_empty_final_assistant_prefill_reaches_the_engine \
    tests/test_model_gate_claude.py::test_verified_thinking_only_assistant_turn_reaches_the_engine
finish_run
