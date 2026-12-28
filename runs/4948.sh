#!/usr/bin/env bash
# Package #4948: the browser tool's rules, lifecycle and platforms. A question is asked once and names what it is about,
# a refusal names its rule and site, and air gap switched on during a load stops the next request (#1262, #1265); a dead
# browser is cleared away and replaced once, an unused one is closed, the agent's window in a paired Firefox too (#1291);
# a long home folder gets a short private socket (#4343); the kill switch and DevTools tests wait for what they need
# (#2932, #2933); the summary lines (#1138).
# Needs Rust and bash; the crates are built outside the Codex workspace, against stand-in browsers. No model, no GPU.
# A real browser, macOS and Windows are not run here.
# est_minutes=15
set -u
cd "$(dirname "$0")/.." || exit 1
root=$PWD result=PASS
work=$(mktemp -d) || exit 1
# RAGON_RUN_HOME: a folder to build in that is kept, so that a second run is short.
target=${RAGON_RUN_HOME:-$work}/target
locks=
cleanup() {
    rm -rf -- "$work"
    for lock in $locks; do rm -f -- "$lock"; done
}
trap cleanup EXIT

# part CRATE LEAST TESTS...: all tests of the crate, at least LEAST of them, and the named ones among them.
part() {
    crate=$1 least=$2
    shift 2
    lock=$root/ragon-rs/$crate/Cargo.lock
    [ -e "$lock" ] || locks="$locks $lock"
    echo "== $crate"
    cargo test --release --no-fail-fast -j "${RAGON_RUN_JOBS:-4}" --target-dir "$target" \
        --manifest-path "ragon-rs/$crate/Cargo.toml" >"$work/$crate.log" 2>&1
    code=$?
    grep -E '^(test |error|warning: unused)|panicked at|^test result' "$work/$crate.log" | grep -v ' \.\.\. ok$'
    passed=$(grep -cE '^test .* \.\.\. ok$' "$work/$crate.log")
    echo "$crate: exit $code, $passed passed"
    if [ "$code" -ne 0 ] || [ "$passed" -lt "$least" ]; then
        tail -n 60 "$work/$crate.log"
        result=FAIL
    fi
    for name in "$@"; do
        grep -qE "^test (.*::)?$name \.\.\. ok$" "$work/$crate.log" || { echo "FAILED or not run: $name"; result=FAIL; }
    done
}

part browser 600 \
    a_page_asks_the_carry_over_for_its_embedded_frames_once_and_loads_none_unasked \
    an_air_gap_switched_on_during_a_load_stops_its_next_request \
    an_unreadable_configuration_says_that_the_browser_rules_are_off \
    a_refused_address_names_its_rule_and_site_in_an_unattended_run \
    a_refused_browser_folder_is_named_with_the_way_to_fix_it \
    a_browser_that_died_is_noticed_cleared_away_and_replaced_once \
    a_browser_whose_main_process_left_the_scope_is_not_called_capped \
    the_idle_watcher_closes_the_browser_and_the_next_answer_says_why \
    the_idle_close_closes_the_agents_window_in_the_paired_firefox_too \
    a_persons_browser_behind_the_channel_closes_when_idle_only_with_the_switch_on \
    a_turn_in_a_long_home_folder_gets_a_socket_that_can_be_opened \
    a_short_socket_folder_that_is_not_only_this_accounts_is_refused \
    a_command_the_browser_never_answers_is_named_in_the_error \
    summaries_are_off_by_default_and_requirements_win \
    the_summaries_switch_adds_the_terminal_lines_and_off_changes_nothing
part automations-runner 50 \
    a_helpers_refusals_are_listed_when_the_server_is_this_runs_own \
    the_browser_declaration_hands_on_a_configuration_kept_elsewhere

echo "RUN-RESULT issue=4948 result=$result platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m) head=$(git rev-parse HEAD) needs=none"
[ "$result" = PASS ]
