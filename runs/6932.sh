#!/usr/bin/env bash
# est_minutes=12 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,python3
# Tracker #6932: the Signal bridge of a node paired with a primary opens no connection to Signal.
# First the daemon with a stand-in signal-cli, then the role that `ragon web` tells it.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6932 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs
# The crates build by themselves only outside the workspace of the Codex export.
rm -f "$fixture/source/ragon-rs/Cargo.toml"
# check CRATE "CARGO TARGET" TEST...: each test alone, its crate built once.
check() {
    local crate=$1 target=$2 name log
    shift 2
    for name in "$@"; do
        log="$RUN_EVIDENCE/$crate-${name##*::}.log"
        # shellcheck disable=SC2086 # The target is an option and its value.
        cargo test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$fixture/source/ragon-rs/$crate/Cargo.toml" \
            $target "$name" -- --exact > "$log" 2>&1 ||
            { tail -n 30 "$log"; return 1; }
        expect_cargo_pass "$log" "$name" || { echo "$name did not run"; return 1; }
    done
}
check signal "--test daemon" \
    a_bridge_left_on_a_secondary_node_does_not_connect_to_signal \
    a_bridge_that_is_told_no_role_does_not_connect_to_signal \
    a_bridge_whose_web_does_not_know_the_role_route_connects_to_signal \
    a_bridge_whose_older_web_refuses_its_key_for_the_role_connects_to_signal \
    a_bridge_whose_cookie_brings_the_role_of_a_secondary_does_not_connect_to_signal \
    a_web_that_never_answers_the_role_is_given_up_and_said_in_the_status \
    a_bridge_moved_to_another_web_while_it_asks_goes_by_that_ones_role \
    a_bridge_whose_web_holds_the_air_gap_question_still_ends_when_told_to_stop
check signal --lib \
    serve::tests::the_bridge_starts_once_its_node_is_no_secondary_and_ends_once_it_is \
    serve::tests::the_waiting_bridge_names_the_primary_by_its_advertised_name \
    serve::tests::a_running_bridge_goes_on_while_the_question_for_the_role_is_not_answered \
    serve::tests::a_bridge_whose_web_holds_a_question_still_ends_once_its_node_is_a_secondary \
    serve::tests::the_role_is_asked_with_the_device_cookie_when_the_binding_key_is_refused \
    sidecar::tests::the_waiting_status_is_paired_with_fresh_health \
    sidecar::tests::the_status_of_a_bridge_that_waits_for_its_role_says_why
check web "--test primary_only" \
    the_bridge_on_this_machine_is_told_the_nodes_role \
    the_bridge_is_told_the_primarys_advertised_name
check web "--test auth_login" \
    a_bridge_set_up_at_this_primary_stops_once_the_home_belongs_to_another \
    a_bridge_of_an_account_that_is_not_served_is_told_so_whoever_is_served
finish_run
