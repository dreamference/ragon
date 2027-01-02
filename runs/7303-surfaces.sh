#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux scope=shared kit=none tools=cargo,python3.11,node
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7303 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
printf 'head=%s\n' "$RUN_HEAD"
cd "$RUN_REPO"
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy, tzlocal'; then
    prepare_run_python tzlocal
fi
export_codex
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0
cd "$fixture/src/codex-rs"
cargo build --release -j "${CARGO_BUILD_JOBS:-4}" -p ragon-web-server --example signin_node \
    2>&1 | tee "$RUN_EVIDENCE/build.log"
export RAGON_WEB_SIGNIN_NODE="$CARGO_TARGET_DIR/release/examples/signin_node"
for test in \
    auth::commands::empty_password_tests::remote_empty_password_stops_before_a_grant_for_any_username \
    auth::prove::tests::the_terminal_repeats_mismatched_empty_password_replacements \
    auth::prove::tests::the_terminal_replaces_a_one_time_password \
    auth::prove::tests::password_stdin_tells_the_user_how_to_replace_an_empty_password \
    auth::prove::tests::a_local_address_of_another_node_gets_no_empty_password_grant \
    auth::prove::tests::the_sign_in_screen_replaces_an_empty_password \
    auth::prove::tests::a_taken_new_password_is_not_called_refused_when_another_account_is_stored
do
    log="$RUN_EVIDENCE/${test##*::}.log"
    cargo test --release -j "${CARGO_BUILD_JOBS:-4}" -p ragon-launcher --lib "$test" -- --exact \
        2>&1 | tee "$log"
    expect_cargo_pass "$log" "$test"
done
cd "$RUN_REPO"
web=tests/test_web_signin_real.py
js=tests/test_login_home_company_handoff.py
run_pytest 11 --assert=plain --tb=short --show-capture=no \
    "$web::test_node_pages_ask_for_a_new_password_for_empty_accounts" \
    "$web::test_served_page_uses_only_the_servers_account_for_empty_password_replacement" \
    "$web::test_local_and_remote_pages_mark_whether_empty_password_is_allowed" \
    "$web::test_remote_empty_password_is_refused_at_the_web_route" \
    "$js::test_empty_password_on_the_served_page_asks_for_replacement_with_the_served_page_marker" \
    "$js::test_empty_password_from_elsewhere_stays_in_the_page"
finish_run
