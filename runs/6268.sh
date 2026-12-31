#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux scope=shared kit=none tools=git,python3.11
# covers: A node job's commit leaves the --out folder alone, tracked files in it included.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6268 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
copy_source --exclude=./codex . || exit 1
cd "$fixture/source"
run_pytest 8 \
    tests/test_node.py::test_out_on_a_tracked_folder_leaves_it_out_of_the_commit \
    tests/test_node.py::test_out_files_are_kept_beside_the_job_and_never_committed \
    tests/test_node.py::test_out_cannot_reach_outside_the_worktree_through_a_link
finish_run
