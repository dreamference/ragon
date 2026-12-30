#!/bin/bash
# Run script for tracker #6082: a failed restore of an Advisor setup leaves every file it replaces whole and owner-only.
# est_minutes=2 needs=none platform=linux scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6082 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
command=tests/test_advisor_command.py
run_pytest 16 "$command::test_snapshot_restore_keeps_existing_journal_on_write_failure" \
    "$command::test_snapshot_restore_success_publishes_saved_journal_with_private_permissions" \
    "$command::test_a_replacement_that_cannot_be_created_leaves_the_file_as_it_was" \
    "$command::test_a_restore_that_is_cut_off_leaves_each_file_whole" \
    "$command::test_a_private_file_has_no_wider_permissions_before_it_is_in_place" \
    "$command::test_a_removal_deletes_what_a_killed_write_left" \
    "$command::test_a_rollback_deletes_what_a_killed_write_left" \
    "$command::test_a_windows_removal_with_the_preview_off_deletes_what_a_killed_write_left"
finish_run
