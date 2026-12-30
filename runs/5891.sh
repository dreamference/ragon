#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=python3.11
# Verify the matched stop from loopback peers in streamed and complete Messages replies.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5891 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux
copy_source dreamference tests ragon-rs/tests/fixtures/node_key_lines.json || exit 1
prepare_run_python Pillow 'tzlocal>=5.0' || exit 1
cd "$fixture/source"
run_pytest 2 tests/test_front_door_gate.py::test_a_routed_claude_message_reports_its_matched_stop
finish_run
