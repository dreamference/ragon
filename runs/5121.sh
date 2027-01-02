#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=git,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5121 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
prepare_run_python Pillow 'tzlocal>=5.0'
run_pytest 6 \
    tests/test_front_door_gate.py::test_a_conversation_without_a_session_id_stays_on_its_node \
    tests/test_front_door_gate.py::test_a_messages_session_keeps_its_node_and_one_without_a_name_has_none \
    tests/test_front_door_gate.py::test_a_messages_request_beside_a_busy_primary_is_answered_by_a_node \
    tests/test_front_door_gate.py::test_accounts_ready_bypasses_http_proxy \
    tests/test_front_door_gate.py::test_messages_waits_for_a_loaded_accounts_service
finish_run
