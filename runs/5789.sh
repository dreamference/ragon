#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,openssl,docker
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5789 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
cd "$RUN_REPO"
run_pytest 7 \
    tests/test_primary_backup.py::test_company_sign_in_after_restore_on_a_fresh_primary \
    tests/test_primary_backup.py::test_an_old_backup_asks_to_set_up_company_sign_in_again \
    tests/test_primary_backup.py::test_restore_rolls_back_the_company_key_if_the_account_copy_fails \
    tests/test_primary_backup.py::test_a_failed_restore_puts_the_company_key_back_on_a_full_disk \
    tests/test_move_primary.py::test_company_sign_in_after_live_move \
    tests/test_move_primary.py::test_live_move_rolls_back_company_sign_in_after_a_later_step_fails \
    tests/test_service_key_windows_acl.py::test_the_primary_file_write_sets_the_windows_acl_although_fchmod_exists
finish_run
