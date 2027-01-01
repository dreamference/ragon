#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5268 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 9 tests/test_admin_accounts.py::test_damaged_groups_hide_only_the_group_picker \
    "tests/test_admin_accounts.py::test_remove_and_purge_succeed_and_say_so_with_damaged_groups" \
    "tests/test_admin_accounts.py::test_remove_and_purge_succeed_and_say_so_when_groups_cannot_be_looked_up" \
    tests/test_accounts_user_actions.py::test_remove_succeeds_and_says_so_with_damaged_groups \
    tests/test_accounts_user_actions.py::test_remove_succeeds_and_says_so_when_groups_cannot_be_looked_up \
    tests/test_accounts_groups.py::test_forget_removed_says_when_the_file_cannot_be_written \
    tests/test_accounts_groups.py::test_forget_removed_says_nothing_and_writes_nothing_without_a_file
finish_run
