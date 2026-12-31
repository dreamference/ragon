#!/usr/bin/env bash
# Tracker #5108: a slow wipe of a removed account's files leaves the accounts store writable, the account is never
# restored meanwhile, and the erasure notices come from the text catalog. A temporary store; no account or service.
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5108 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 9 \
    tests/test_account_lifecycle.py::test_a_slow_erasure_in_the_service_holds_up_no_other_request \
    tests/test_account_lifecycle.py::test_self_erasure_in_the_service_holds_up_no_other_request \
    tests/test_accounts_service_start.py::test_the_listener_serves_while_the_startup_erasure_wipes \
    tests/test_account_lifecycle.py::test_slow_erasure_allows_an_unrelated_account_write \
    tests/test_account_lifecycle.py::test_an_account_cannot_be_restored_while_its_files_are_wiped \
    tests/test_account_lifecycle.py::test_a_failed_wipe_keeps_the_expired_account_for_the_next_sweep \
    tests/test_account_lifecycle.py::test_erasure_notices_come_from_the_text_catalog \
    tests/test_account_lifecycle.py::test_legacy_keep_uses_original_removal_time \
    tests/test_account_lifecycle.py::test_overdue_legacy_erasure_preserves_account_id_for_unmanaged_copies
finish_run
