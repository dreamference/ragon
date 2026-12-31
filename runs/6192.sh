#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=python3.11
# A second backup status decrypts nothing; a changed backup is verified again.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6192 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
run_pytest 4 tests/test_admin_backups.py::test_a_second_status_does_not_decrypt_the_backups_again \
    tests/test_admin_backups.py::test_a_backup_changed_after_it_was_verified_is_verified_again \
    tests/test_admin_backups.py::test_a_changed_backup_is_verified_again_where_the_change_time_is_the_creation_time \
    tests/test_admin_backups.py::test_a_verification_that_another_reader_overwrote_is_done_again_and_no_more
finish_run
