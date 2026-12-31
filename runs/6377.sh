#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
# covers: editing one field of a group keeps its members and other limits; an explicit empty value clears one.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6377 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
cd "$RUN_REPO"
tests=(
    tests/test_admin_accounts.py::test_group_session_limit_edit_preserves_members_and_daily_limit
    tests/test_admin_accounts.py::test_group_edit_clears_only_the_fields_sent_empty
)
run_pytest 2 "${tests[@]}" || exit 1
finish_run
