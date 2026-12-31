#!/usr/bin/env bash
# Tracker #5220: `node fetch` says that a job changed no files, a refused file time does not withhold the receipt and
# a cut file still does, and the contract names each command that sends job-list. A scripted node; no network.
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5220 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 9 \
    tests/test_node.py::test_fetch_reports_that_a_finished_job_changed_no_files \
    tests/test_node.py::test_fetch_reports_or_acknowledges_results \
    tests/test_node.py::test_fetch_acknowledges_only_complete_results \
    tests/test_admin_remote_map.py::test_the_job_list_row_names_every_command_that_sends_it
finish_run
