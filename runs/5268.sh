#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5268 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 11 tests/test_admin_accounts.py::test_damaged_groups_hide_only_the_group_picker \
    tests/test_admin_accounts.py::test_remove_needs_no_groups_file_and_purge_waits_for_its_repair \
    tests/test_accounts_user_actions.py::test_remove_needs_no_groups_file \
    tests/test_accounts_groups.py::test_an_erasure_says_what_keeps_the_person_in_the_file \
    tests/test_accounts_groups.py::test_an_erasure_without_a_file_makes_none
finish_run
