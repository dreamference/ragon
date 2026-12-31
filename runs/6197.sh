#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6197 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

prepare_run_python
cd "$RUN_REPO"
run_pytest 15 tests/test_node_job_error_paths.py \
    -k 'no_longer_offered or keep_time or never_heard or no_longer_lists or interrupted_note or another_sender or does_not_answer or older_list or written_while or node_stamped or is_offered or asked_for_again or goes_away or silent_nodes or search_for_a_node' || exit 1
finish_run
