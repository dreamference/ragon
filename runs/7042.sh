#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=python3.11,pytest,systemd-socket-activate
# Check the Windows collection guard and the real Linux socket conflict.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7042 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
unset RAGON_TEST_SIMULATE_WINDOWS
select_run_python
"$RUN_PYTHON" -m pytest -q \
    tests/test_service_port_conflicts.py::test_cluster_door_fixture_is_skipped_in_windows_simulation \
    tests/test_service_port_conflicts.py::test_cluster_door_socket_activation \
    | tee "$RUN_EVIDENCE/7042.log"
grep -Eq '^2 passed([,[:space:]]|$)' "$RUN_EVIDENCE/7042.log"
finish_run
