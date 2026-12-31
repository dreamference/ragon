#!/bin/bash
# Run script for tracker #6283: a receive removes a dead receive's staging folder.
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none
# The real function against stand-in machines and plugs: no model, no GPU, no network.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6283 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
run_pytest 5 "tests/test_node.py::test_receive_removes_the_staging_folder_of_a_dead_process" \
    "tests/test_node.py::test_receive_keeps_the_folder_of_a_running_receive_of_the_old_layout" \
    "tests/test_node.py::test_a_sweep_leaves_the_folder_a_receive_with_the_same_pid_just_made" \
    "tests/test_node.py::test_receive_on_windows_keeps_an_unmarked_folder_without_signalling" \
    "tests/test_node.py::test_receive_goes_on_when_another_folders_lock_cannot_be_opened"
finish_run
