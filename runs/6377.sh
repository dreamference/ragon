#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,npm
# covers: editing one field of a group keeps its members and other limits; an explicit empty value clears one;
# an edit does not overwrite a concurrent account removal; unsaved edits do not move to another group.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6377 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
cd "$RUN_REPO"
tests=(
    tests/test_admin_accounts.py::test_group_session_limit_edit_preserves_members_and_daily_limit
    tests/test_admin_accounts.py::test_group_edit_clears_only_the_fields_sent_empty
    tests/test_accounts_groups.py::test_a_group_edit_and_an_account_removal_do_not_overwrite_each_other
    tests/test_accounts_groups.py::test_members_that_are_not_a_list_of_names_are_refused
)
run_pytest 8 "${tests[@]}" || exit 1
copy_source desktop/ui desktop/shared ragon-rs/web
cd "$fixture/source/desktop/ui"
install_js 2>&1 | tee "$RUN_EVIDENCE/npm.log"
npm test -- src/admin/pages/accounts/AccountsPage.test.tsx -t 'bug #6377' --reporter=json \
    --outputFile="$RUN_EVIDENCE/form.json" 2>&1 | tee "$RUN_EVIDENCE/form.log"
expect_vitest_passes "$RUN_EVIDENCE/form.json" 3 'bug #6377' || exit 1
finish_run
