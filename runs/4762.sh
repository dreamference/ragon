#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none
# covers: a removed account's private data is erased, a failed erasure is reported and tried again.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4762 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

prepare_run_python || exit 1
copy_source contracts dreamference scripts tests install.sh
cd "$fixture/source"
run_pytest 36 tests/test_account_lifecycle.py \
    tests/test_accounts_admin.py::test_accounts_admin_add_list_promote_demote_remove \
    tests/test_accounts_oauth.py::test_delete_account_and_the_last_admin \
    tests/test_accounts_service_start.py::test_feedback_retention_runs_without_requests \
    tests/test_accounts_service_start.py::test_primary_listener_erases_on_the_hour_without_requests \
    tests/test_accounts_oauth.py::test_self_delete_reports_pending_and_can_finish \
    tests/test_accounts_admin.py::test_cli_remove_service_account_revokes_its_key \
    tests/test_admin_accounts.py::test_step_up_purge_erases_rows_and_owned_phone_files \
    tests/test_admin_accounts.py::test_admin_can_see_pending_private_home_and_retry_instructions
finish_run
