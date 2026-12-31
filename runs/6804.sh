#!/usr/bin/env bash
# Tracker #6804: fleet settings round-trip and refusal diagnostics in temporary homes.
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6804 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 2 \
    tests/test_admin_x14_4.py::test_fleet_round_trip_uses_default_for_invalid_stored_setting \
    'tests/test_admin_x14_4.py::test_refused_fleet_import_leaves_settings_nodes_and_placement_unchanged[settings]'
finish_run
