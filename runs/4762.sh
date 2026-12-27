#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared
set -u
cd "${RUN_REPO:-$(dirname "$0")/..}" || exit 1
head=$(git rev-parse HEAD) || exit 1
result=FAIL
if python3 -m pytest -q tests/test_account_lifecycle.py \
    tests/test_accounts_admin.py::test_accounts_admin_add_list_promote_demote_remove \
    tests/test_accounts_oauth.py::test_delete_account_and_the_last_admin \
    tests/test_accounts_service_start.py::test_feedback_retention_runs_without_requests; then
    result=PASS
fi
printf 'RUN-RESULT issue=4762 result=%s platform=%s head=%s needs=none\n' "$result" "${RUN_PLATFORM:-$(uname -s)}" "$head"
[[ $result == PASS ]]
