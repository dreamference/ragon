#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=python3.11
# Exercise valid and invalid assistant prefill against a loopback Messages gate.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5893 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux
copy_source dreamference tests ragon-rs/tests/fixtures/node_key_lines.json || exit 1
prepare_run_python Pillow || exit 1
cd "$fixture/source"
run_pytest 1 tests/test_model_gate_claude.py::test_non_text_assistant_prefill_returns_invalid_request
finish_run
