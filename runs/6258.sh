#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6258 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python
fi
export PYTHONDONTWRITEBYTECODE=1
cd "$RUN_REPO"
tests=tests/test_node_serve_admin.py
run_pytest 8 \
    "$tests::test_a_member_behind_the_primary_accepts_a_fresh_envelope" \
    "$tests::test_an_envelope_taken_early_is_used_for_as_long_as_it_stays_valid" \
    "$tests::test_an_envelope_outside_the_time_window_is_refused" \
    "$tests::test_an_expired_or_overlong_token_is_refused" \
    "$tests::test_a_used_nonce_is_refused"
finish_run
