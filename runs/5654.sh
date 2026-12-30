#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5654 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs contracts || exit 1
cd "$fixture/source"
rm ragon-rs/Cargo.toml
prove() {
    local crate=$1 name=$2
    shift 2
    local log="$RUN_EVIDENCE/${name##*::}.log"
    CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 \
        cargo test --jobs "${CARGO_BUILD_JOBS:-4}" --manifest-path "ragon-rs/$crate/Cargo.toml" \
        "$@" "$name" -- --exact >"$log" 2>&1 || { tail -n 40 "$log"; return 1; }
    expect_cargo_pass "$log" "$name" || return 1
    tail -n 12 "$log"
}
prove automations-sched delete_during_active_run_has_no_post_delete_effects --test scheduler
prove automations-sched deletion_before_admission_prevents_launch --test scheduler
prove automations-sched deletion_before_skip_or_wait_note_does_not_abort_tick --test scheduler
prove automations-sched deletion_before_missed_history_does_not_abort_tick --test scheduler
prove automations-sched host::tests::dead_non_night_runner_allows_deletion --lib
prove automations-runner setup_skip_closes_owned_transport_before_terminal_record --test runner
prove automations-runner finished_turn_closes_owned_transport_before_terminal_record --test runner
prove automations-runner failed_attempt_keeps_record_active_until_next_attempt --test runner
finish_run
