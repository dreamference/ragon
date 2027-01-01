#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=git,python3.11
# covers: A job diagnoses setup output that would be lost on environment reuse.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6288 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
copy_source --exclude=./codex . || exit 1
cd "$fixture/source"
run_pytest 8 \
    tests/test_node.py::test_setup_output_in_the_worktree_is_there_for_the_second_job \
    tests/test_node.py::test_setup_that_creates_an_empty_directory_is_refused_for_both_jobs \
    tests/test_node.py::test_a_checkout_that_is_not_clean_is_not_blamed_on_the_setup_command \
    tests/test_node.py::test_setup_that_changes_an_already_modified_file_is_refused_for_both_jobs \
    tests/test_node.py::test_setup_output_is_refused_when_git_is_set_to_hide_untracked_files \
    tests/test_node.py::test_a_jobs_new_files_come_back_when_git_is_set_to_hide_untracked_files \
    tests/test_node.py::test_a_jobs_environment_is_built_once_per_lock_file_content_and_bound_read_only
finish_run
