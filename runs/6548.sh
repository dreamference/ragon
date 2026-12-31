#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux scope=shared kit=none tools=cargo
set -eu
source "${RUN_REPO:?}/runs/common.bash"
start_run 6548 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
# The launcher manifest is valid only inside the exported workspace.
rm -f "$fixture/source/ragon-rs/Cargo.toml"
for test_name in a_saved_run_now_with_a_terminal_record_is_not_replayed_after_restart \
    accepted_run_now_survives_restart_before_first_tick \
    accepted_run_now_survives_a_first_tick_that_could_not_read_the_store \
    a_run_now_accepted_by_another_process_runs_on_the_loop_that_has_booted \
    a_dropped_run_now_is_kept_until_its_record_can_be_written \
    a_run_now_that_waits_for_a_slot_is_queued_once \
    a_run_now_of_a_deleted_automation_is_given_up; do
    log="$RUN_EVIDENCE/$test_name.log"
    cargo test --manifest-path "$fixture/source/ragon-rs/automations-sched/Cargo.toml" --test scheduler \
        "$test_name" -- --exact > "$log" 2>&1
    expect_cargo_pass "$log" "$test_name"
done
finish_run
