#!/usr/bin/env bash
# Run script for tracker #6706: a fleet file carries the company sign-in key, and a failed import keeps the old one.
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none
# Accounts in a home of its own: no model, no GPU, no network beyond the test packages.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6706 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
file=tests/test_admin_x14_4.py
run_pytest 17 \
    "$file::test_fleet_import_restores_account_sign_in" \
    "$file::test_fleet_import_preserves_the_local_company_key" \
    "$file::test_fleet_import_damaged_accounts_preserves_existing_store" \
    "$file::test_fleet_import_carries_the_company_sign_in_key" \
    "$file::test_fleet_import_of_a_file_without_the_key_says_to_set_company_sign_in_up_again" \
    "$file::test_a_failed_accounts_copy_keeps_the_company_key" \
    "$file::test_a_failed_accounts_copy_puts_the_company_key_back_on_a_full_disk" \
    "$file::test_a_failed_first_accounts_copy_leaves_the_key_as_it_was" \
    "$file::test_accounts_built_aside_leave_the_live_company_key_alone" \
    "$file::test_a_failed_accounts_take_puts_the_key_back_and_leaves_no_new_database" \
    "$file::test_a_failed_import_on_a_disk_without_links_leaves_the_key_as_it_was" \
    "$file::test_empty_accounts_built_aside_leave_the_live_company_key_alone"
finish_run
