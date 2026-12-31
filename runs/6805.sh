#!/usr/bin/env bash
# Tracker #6805: fleet member dispatch with an isolated home and a stubbed wire.
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6805 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 1 tests/test_admin_fleet.py::test_fleet_sends_member_step_without_a_local_node_id
finish_run
