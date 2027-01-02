#!/bin/bash
# Run script: bug #4795, connecting an App from the public page by pasting the address back
# (ragon-rs/web/src/apps_connect.rs).
# est_minutes=5 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# The tests serve the real page over TLS in this process, with stand-ins for the accounts and the
# Google service: no model, no network, no account.
#   bash runs/4795.sh      CARGO_TARGET_DIR and CARGO_BUILD_JOBS are cargo's own
set -u

export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE="${RUN_ISSUE:-4795}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]' | sed 's/^darwin$/mac/')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-proof-4795-$RUN_HEAD}"
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4795 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs || exit 1
# The launcher manifest belongs to the patched Codex workspace.
rm -- "$fixture/source/ragon-rs/Cargo.toml" || exit 1
cd "$fixture/source/ragon-rs/web" || exit 1
result=PASS
log="$RUN_EVIDENCE/cargo.log"
cargo test --lib --test public_wiring --test public_policy -- app connect air_gap every_way_to_copy full_table > "$log" 2>&1 || result=FAIL
tail -n 40 "$log"
# By name, so a test that is gone or renamed cannot pass unnoticed.
for name in the_page_the_node_serves_connects_an_app what_another_session_or_app_started_is_refused_and_stays_usable the_air_gap_and_a_missing_credential_keep_google_out \
    an_app_is_connected_by_what_the_session_that_started_it_pastes the_connect_routes_keep_the_transport_checks_and_are_not_on_the_lan \
    every_way_to_copy_the_code_gives_the_provider_the_same_one a_full_table_of_waiting_connects_refuses_the_next \
    oversized_connector_values_are_refused_before_contacting_the_provider apps_connect::tests::a_copied_code_is_the_same_however_it_was_copied \
    apps_connect::tests::an_expired_request_is_refused_and_pruned; do
    grep -Fxq "test $name ... ok" "$log" || { echo "not green: $name"; result=FAIL; }
done
[ "$result" = PASS ] || exit 1
finish_run
