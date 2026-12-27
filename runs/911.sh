#!/usr/bin/env bash
# est_minutes=3
# The access suite supplies disposable accounts and engines. FrontDoor starts
# primary and worker gate processes with stand-in engines on loopback.
set -eu
cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
result=FAIL
trap 'printf "RUN-RESULT issue=911 result=%s platform=linux head=%s needs=none\n" "$result" "$head"' EXIT
"${PYTHON:-python3}" -m pytest -q \
    tests/test_model_gate_claude_access.py \
    tests/test_front_door_gate.py::test_a_messages_session_keeps_its_node_and_one_without_a_name_has_none \
    tests/test_front_door_gate.py::test_what_a_key_uses_on_the_nodes_is_counted
result=PASS
