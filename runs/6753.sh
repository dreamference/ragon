#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
# covers: a thread move cut off at any write, or while it undoes itself, is undone with --restore, whatever the history's size.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6753 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 13 \
    tests/test_accounts_thread_move.py::test_a_first_move_keeps_files_named_like_its_new_database \
    tests/test_accounts_thread_move.py::test_a_large_history_can_be_put_back \
    tests/test_accounts_thread_move.py::test_a_move_cut_off_at_any_write_can_be_undone_or_run_again \
    tests/test_accounts_thread_move.py::test_a_restore_cut_off_at_any_write_can_be_run_again \
    tests/test_accounts_thread_move.py::test_a_rollback_cut_off_at_any_file_can_be_undone_with_restore \
    tests/test_accounts_thread_move.py::test_a_move_that_fails_before_the_removal_writes_nothing_into_the_owners_home \
    tests/test_accounts_thread_move.py::test_a_rollback_keeps_what_the_owner_wrote_during_the_move
finish_run
