#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=python3.11,docker
# Send filtered hosted tools with every kind of choice through a loopback primary, and to the advisor.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5897 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux
copy_source dreamference tests ragon-rs/tests/fixtures/node_key_lines.json || exit 1
prepare_run_python Pillow 'tzlocal>=5.0' || exit 1
cd "$fixture/source"
run_pytest 12 tests/test_front_door_gate.py::test_hosted_tool_filter_never_forwards_a_dangling_choice \
    tests/test_front_door_gate.py::test_an_allowed_tools_choice_of_a_kept_tool_is_forwarded \
    tests/test_front_door_gate.py::test_an_allowed_tools_choice_of_hosted_tools_only \
    tests/test_front_door_gate.py::test_no_choice_is_forwarded_without_tools \
    tests/test_front_door_advisor.py::test_an_advisor_question_that_selects_a_hosted_tool_gets_its_refusal
finish_run
