#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7303 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

cd "$RUN_REPO"
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy, tzlocal'; then
    prepare_run_python tzlocal
fi
run_pytest 27 --assert=plain --tb=short --show-capture=no \
    tests/test_accounts_oauth.py::test_session_end_reason_belongs_to_the_refresh_holder \
    tests/test_accounts_oauth.py::test_session_end_reason_does_not_accept_a_spent_refresh \
    tests/test_accounts_oauth.py::test_served_empty_password_can_be_replaced_only_for_the_served_account \
    tests/test_accounts_oauth.py::test_remote_empty_password_for_every_page_has_one_answer_and_no_state_change \
    tests/test_accounts_oauth.py::test_a_live_session_does_not_make_an_empty_password_replaceable_remotely \
    tests/test_accounts_oauth.py::test_ordinary_node_web_grant_asks_for_a_new_password \
    tests/test_accounts_oauth.py::test_access_token_revoke_records_signed_out \
    tests/test_accounts_oauth.py::test_session_delete_records_signed_out \
    tests/test_accounts_oauth.py::test_remembered_browser_sign_out_records_signed_out \
    tests/test_accounts_store.py::test_password_replacement_preserves_a_password_written_during_validation \
    tests/test_accounts_store.py::test_empty_password_replacement_requires_the_same_still_empty_account \
    tests/test_accounts_store.py::test_open_session_requires_the_expected_account \
    tests/test_accounts_store.py::test_session_reasons_allow_old_and_new_writers_on_one_database \
    tests/test_account_invites.py::test_issuing_a_reset_link_records_reset_for_the_ended_session \
    tests/test_account_invites.py::test_redeeming_a_reset_link_records_reset_for_sessions_opened_since_issue
finish_run
