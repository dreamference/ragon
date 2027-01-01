#!/usr/bin/env bash
# Tracker #6457: a secondary that `node migrate` registered gets its service key with the admin's approval.
# A real accounts service and the pairing of both sides on loopback; no GPU, model or second machine.
# est_minutes=4 needs=none platform=linux,spark scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6457 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
copy_source . || exit 1
cd "$fixture/source"
file=tests/test_pairing_requests.py
run_pytest 7 "$file::test_an_approved_pairing_gives_a_migrated_secondary_its_service_key" \
    "$file::test_only_an_approved_pairing_gives_a_reserved_account_its_key" \
    "$file::test_a_service_key_is_kept_when_the_last_step_here_fails" \
    "$file::test_a_migrated_secondary_paired_the_old_way_gets_its_key_once_its_old_pairing_is_removed" \
    "$file::test_a_revoked_service_key_is_not_replaced_by_a_later_approval" \
    tests/test_secondary_pairing.py::test_an_expired_request_for_a_service_key_leaves_the_node_with_its_primary \
    tests/test_accounts_limiter.py::test_a_node_whose_account_was_reserved_is_told_what_its_admin_has_to_do
finish_run
