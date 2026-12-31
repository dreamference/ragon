#!/usr/bin/env bash
# Tracker #6657: a Windows host that dies while it gives the cloud store back does not hold it. This script emulates
# the Windows byte lock; on Windows itself run the same tests with pytest. A temporary store.
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6657 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 7 \
    tests/test_model_gate_cloud_task_store_edges.py::test_a_host_that_dies_while_it_leaves_does_not_hold_the_store \
    tests/test_model_gate_cloud_task_store_edges.py::test_a_windows_host_shares_a_store_on_a_disk_without_hard_links \
    tests/test_model_gate_cloud_task_store_edges.py::test_another_process_is_kept_out_until_the_holder_dies \
    tests/test_model_gate_cloud_task_store_edges.py::test_a_windows_host_and_a_container_gate_exclude_each_other \
    tests/test_model_gate_cloud_task_store_edges.py::test_a_claim_left_by_a_dead_process_does_not_hold_the_store
finish_run
