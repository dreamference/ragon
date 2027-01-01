#!/usr/bin/env bash
# est_minutes=40 needs=none scope=platform-specific:macos kit=none tools=cargo,git,python3
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-5595}" RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 5595 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
# The tests name the system themselves; a named accounts service of this machine would change their answer.
unset RAGON_ACCOUNTS_URL RAGON_NODE_DIR DREAMFERENCE_ACCOUNTS_ENABLED
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
export_codex
# The web crate alone, outside the workspace of the checkout.
rm "$fixture/source/ragon-rs/Cargo.toml"
for test in a_mac_without_a_primary_offers_no_sign_in a_mac_without_a_primary_refuses_every_way_to_sign_in \
    the_public_listener_of_a_mac_without_a_primary_offers_no_sign_in \
    the_desktop_app_reaches_the_automations_of_a_mac_without_a_primary the_commands_of_a_mac_without_a_primary_name_no_account \
    the_commands_of_a_mac_follow_the_accounts_port_of_its_running_server a_mac_server_that_says_nothing_of_sign_in_is_not_refused; do
    (cd "$fixture/source" && cargo test --manifest-path ragon-rs/web/Cargo.toml -j 4 --lib "cli::tests::$test" -- --exact) 2>&1 |
        tee "$RUN_EVIDENCE/$test.log"
    expect_cargo_pass "$RUN_EVIDENCE/$test.log" "cli::tests::$test"
done
for test in a_mac_without_a_primary_says_that_it_keeps_no_accounts a_mac_without_a_primary_keeps_the_error_of_a_gate_that_answers; do
    login=auth::commands::login::tests::$test
    (cd "$fixture/src/codex-rs" && cargo test --release -p ragon-launcher --lib -j 4 --target-dir "$fixture/target" "$login" -- --exact) 2>&1 |
        tee "$RUN_EVIDENCE/$test.log"
    expect_cargo_pass "$RUN_EVIDENCE/$test.log" "$login"
done
finish_run
