#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=shared kit=none
# Run script for #6675: a repository turn keeps its bounds after the last page following it closes.
# A stand-in app-server and forge: no model, no network.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_ISSUE=6675
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6675 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ragon-rs contracts dreamference
# The web crate can run without the launcher or the Codex workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0
names=(a_turn_keeps_its_bounds_when_the_last_page_following_it_closes
    a_command_that_ended_unfollowed_does_not_trip_the_command_bound
    a_command_that_started_unfollowed_is_bounded
    tool_calls_made_unfollowed_count
    a_tool_call_told_twice_counts_once
    a_notification_before_the_turn_list_is_applied
    an_unfollowed_turn_stays_busy_until_it_ends
    a_command_another_page_saw_end_is_gone_from_the_watch
    an_item_another_page_saw_start_is_on_the_watch
    pages_that_close_together_leave_the_watch_to_the_server
    a_failed_connection_keeps_the_watch
    repeated_connection_refusals_do_not_end_an_orphaned_watch
    a_confirmed_app_server_exit_ends_an_orphaned_watch
    a_refused_turn_list_keeps_the_watch_of_a_loaded_thread
    a_turn_list_refused_every_time_still_holds_the_bounds
    both_lists_refused_every_time_still_hold_the_bounds
    a_turn_list_never_answered_still_holds_the_bounds
    an_unanswered_loaded_thread_list_still_holds_the_bounds
    a_thread_missing_from_an_incomplete_loaded_page_keeps_its_bounds
    an_unanswered_resume_still_holds_the_bounds
    an_older_listed_turn_without_an_answered_resume_still_holds_the_bounds
    a_finished_turn_of_an_idle_loaded_thread_ends_the_watch_while_the_resume_is_refused
    a_thread_status_that_shows_no_end_still_holds_the_bounds
    tool_calls_count_while_the_turn_list_is_refused
    a_refused_turn_list_of_a_thread_not_loaded_ends_the_watch
    a_refused_resume_is_tried_again
    a_refused_resume_still_holds_the_bounds
    a_running_turn_missing_from_the_list_is_followed
    an_interrupt_lost_with_the_connection_is_sent_again
    an_interrupt_of_a_closing_page_is_sent_by_the_next)
tests=("${names[@]/#/chat_repos::tests::}")
cd "$fixture/source"
cargo test --manifest-path ragon-rs/web/Cargo.toml -j "${CARGO_BUILD_JOBS:-4}" --lib -- --exact "${tests[@]}" 2>&1 |
    tee "$RUN_EVIDENCE/web.log"
for test_name in "${tests[@]}"; do
    grep -Fxq "test $test_name ... ok" "$RUN_EVIDENCE/web.log" || exit 1
done
grep -Eq "^test result: ok\. ${#tests[@]} passed; 0 failed; 0 ignored;" "$RUN_EVIDENCE/web.log" || exit 1
finish_run
