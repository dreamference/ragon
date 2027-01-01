#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none tools=python3.11
# covers: move-threads --restore writes nothing over a home or root used since the move.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6295 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
prepare_run_python
cd "$RUN_REPO"
run_pytest 87 \
    tests/test_accounts_thread_move.py::test_a_refused_restore_keeps_a_later_edit_that_is_still_in_the_wal \
    tests/test_accounts_thread_move.py::test_a_refused_restore_leaves_a_half_written_database_and_its_journal \
    tests/test_accounts_thread_move.py::test_a_restore_takes_back_a_half_written_transaction \
    tests/test_accounts_thread_move.py::test_a_killed_removal_that_is_still_in_the_wal_can_be_undone \
    tests/test_accounts_thread_move.py::test_a_restore_stops_when_a_database_changes_while_it_is_checked \
    tests/test_accounts_thread_move.py::test_a_restore_keeps_a_linked_file_and_what_was_written_through_it \
    tests/test_accounts_thread_move.py::test_a_move_with_a_linked_file_is_refused_before_anything_is_written \
    tests/test_accounts_thread_move.py::test_a_restore_cut_off_at_any_write_can_be_run_again \
    tests/test_accounts_thread_move.py::test_a_second_run_cut_off_at_any_write_can_be_undone \
    tests/test_accounts_thread_move.py::test_a_second_run_is_not_undone_over_later_work \
    tests/test_accounts_thread_move.py::test_a_killed_move_is_undone_past_what_sqlite_left_beside_a_database \
    tests/test_accounts_thread_move.py::test_retry_after_database_replacement_preserves_later_work \
    tests/test_accounts_thread_move.py::test_legacy_restore_preserves_recipient_edit \
    tests/test_accounts_thread_move.py::test_stopped_restore_preserves_hidden_rowid \
    tests/test_accounts_thread_move.py::test_restore_recovers_hot_journal_of_retry \
    tests/test_accounts_thread_move.py::test_rows_only_stopped_manifest_explains_manual_recovery \
    tests/test_accounts_thread_move.py::test_restore_refuses_without_writing_when_home_or_root_changed_since_move \
    tests/test_accounts_thread_move.py::test_a_stopped_restore_and_a_record_without_after_can_still_be_restored \
    tests/test_accounts_thread_move.py::test_restore_preserves_same_count_edits \
    tests/test_accounts_thread_move.py::test_restore_refuses_second_restore_while_first_is_writing \
    tests/test_accounts_thread_move.py::test_a_move_and_a_restore_of_the_same_homes_run_one_at_a_time \
    tests/test_accounts_thread_move.py::test_a_second_run_keeps_what_the_root_does_not_hold \
    tests/test_accounts_thread_move.py::test_a_killed_move_is_not_undone_over_later_work \
    tests/test_accounts_thread_move.py::test_a_restore_reads_the_manifest_again_when_it_holds_the_homes \
    tests/test_accounts_thread_move.py::test_a_retry_that_finished_one_of_two_threads_can_be_undone \
    tests/test_accounts_thread_move.py::test_an_older_manifest_does_not_undo_a_same_count_edit_of_the_owner \
    tests/test_accounts_thread_move.py::test_a_move_killed_during_the_removal_is_finished_by_a_second_run
finish_run
