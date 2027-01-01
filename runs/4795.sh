#!/bin/bash
# Run script: bug #4795, connecting an App from the public page by pasting the address back
# (ragon-rs/web/src/apps_connect.rs).
# est_minutes=5
# The tests serve the real page over TLS in this process, with stand-ins for the accounts and the
# Google service: no model, no network, no account.
#   bash runs/4795.sh      CARGO_TARGET_DIR and CARGO_BUILD_JOBS are cargo's own
set -u
cd "$(dirname "$0")/../ragon-rs/web" || exit 1
platform="$(uname -s | tr '[:upper:]' '[:lower:]')"
[ "$platform" = darwin ] && platform=mac
head="$(git rev-parse HEAD 2>/dev/null || echo "${RAGON_RUN_HEAD:-unknown}")"
result=PASS
log="$(cargo test --lib --test public_wiring --test public_policy -- app connect air_gap every_way_to_copy full_table 2>&1)" || result=FAIL
printf '%s\n' "$log" | tail -n 40
# By name, so a test that is gone or renamed cannot pass unnoticed.
for name in the_page_the_node_serves_connects_an_app what_another_session_or_app_started_is_refused_and_stays_usable the_air_gap_and_a_missing_credential_keep_google_out \
    an_app_is_connected_by_what_the_session_that_started_it_pastes the_connect_routes_keep_the_transport_checks_and_are_not_on_the_lan \
    every_way_to_copy_the_code_gives_the_provider_the_same_one a_full_table_of_waiting_connects_refuses_the_next \
    oversized_connector_values_are_refused_before_contacting_the_provider apps_connect::tests::a_copied_code_is_the_same_however_it_was_copied \
    apps_connect::tests::an_expired_request_is_refused_and_pruned; do
    case "$log" in *"test $name ... ok"*) ;; *) echo "not green: $name"; result=FAIL ;; esac
done
echo "RUN-RESULT issue=4795 result=$result platform=$platform head=$head needs=none"
[ "$result" = PASS ]
