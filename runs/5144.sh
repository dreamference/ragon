#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5144 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source --exclude=ragon-rs/Cargo.toml ragon-rs contracts || exit 1
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
manifest="$fixture/source/ragon-rs/automations-runner/Cargo.toml"
for test_name in \
    requirements_forbidding_never_send_no_policy_and_the_run_waits \
    a_run_that_waits_for_a_seat_is_not_ended_by_its_time_limit \
    what_a_heartbeat_asks_before_its_message_shows_is_declined_after_it; do
    log="$RUN_EVIDENCE/$test_name.log"
    cargo test --manifest-path "$manifest" --test runner "$test_name" -- --exact 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$test_name"
done
finish_run
