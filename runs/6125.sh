#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,spark,mac scope=platform-specific kit=none tools=cargo
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6125 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ragon-rs/delegate ragon-rs/safegit ragon-rs/airgapped
# The guard's own work is played on every system. Its parts that ask macOS run on a Mac alone.
names='contain::tests::the_guard_knows_one_whose_parent_ended_before_the_runner
contain::tests::the_guard_knows_one_of_the_commands_session_without_its_parent
contain::tests::a_system_that_does_not_answer_is_asked_again
contain::tests::one_look_that_meets_nobody_is_not_the_end
contain::tests::a_long_run_leaves_room_for_the_last_process
contain::tests::the_guard_leaves_others_alone
contain::tests::the_guard_ends_the_family_when_the_runner_asks
contain::tests::the_guard_leaves_one_alone_that_has_the_pid_of_an_ended_one
contain::tests::one_whose_parent_no_look_met_is_taken_for_a_stranger
exec::tests::killing_parent_runner_terminates_contained_child_tree
exec::tests::killing_parent_runner_terminates_a_grandchild_whose_parent_has_ended
exec::tests::killing_parent_runner_terminates_a_grandchild_of_another_session'
if [[ $(uname -s) == Darwin ]]; then
    names="$names contain::tests::the_guard_is_there_before_the_command
contain::tests::a_run_ends_with_one_that_the_guard_alone_knows"
fi
for test_name in $names; do
    log="$RUN_EVIDENCE/6125-${test_name##*::}.log"
    cargo test --manifest-path "$fixture/source/ragon-rs/delegate/Cargo.toml" --lib -- \
        "$test_name" --exact 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$test_name"
done
finish_run
