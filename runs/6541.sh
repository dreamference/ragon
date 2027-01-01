#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=git,python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6541 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
run_pytest 2 \
    tests/test_ask_conformance_node.py::test_a_node_that_is_not_a_seeded_one_is_stopped_and_refused \
    tests/test_ask_conformance_node.py::test_a_login_disconnect_includes_the_fixture_server_log
finish_run
