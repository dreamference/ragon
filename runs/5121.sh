#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=git,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5121 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
prepare_run_python Pillow 'tzlocal>=5.0'
run_pytest 1 tests/test_front_door_gate.py::test_a_conversation_without_a_session_id_stays_on_its_node
finish_run
