#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=python3.11,docker
# Count through a loopback peer while the primary is held and check the refusal without a tokenizer.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5895 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux
copy_source dreamference tests ragon-rs/tests/fixtures/node_key_lines.json || exit 1
prepare_run_python Pillow 'tzlocal>=5.0' || exit 1
cd "$fixture/source"
run_pytest 6 tests/test_front_door_gate.py::test_a_primary_in_maintenance_counts_claude_tokens_on_a_compatible_peer \
    tests/test_front_door_gate.py::test_a_primary_in_maintenance_refuses_a_count_when_peers_cannot_count \
    tests/test_front_door_gate.py::test_counts_that_nodes_cannot_answer_do_not_stop_their_generation \
    tests/test_front_door_gate.py::test_a_healthy_primary_counts_itself_when_its_nodes_cannot \
    tests/test_front_door_gate.py::test_a_primary_that_cannot_count_asks_its_nodes
finish_run
