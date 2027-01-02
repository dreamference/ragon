#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
# A later person of the same name gets no group and no limits of the earlier one: removal, restore,
# erasure, import, backup, move of the primary, and the change of a 0.9.12 groups file, each through
# the admin actions, the accounts store and the model gate, in a home of its own.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6298 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 68 tests/test_account_settings_identity.py \
    tests/test_account_invites.py::test_the_invite_puts_the_new_account_into_its_group \
    tests/test_admin_accounts.py::test_the_pickers_account_ids_decide_over_a_name_that_went_to_someone_else \
    tests/test_admin_accounts.py::test_an_admin_gives_or_drops_what_an_old_groups_file_held
finish_run
