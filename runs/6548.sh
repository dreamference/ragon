#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux scope=shared kit=none tools=cargo
set -eu
source "$(dirname "$0")/common.bash"
start_run 6548 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
# The launcher manifest is valid only inside the exported workspace.
rm -f "$fixture/source/ragon-rs/Cargo.toml"
test_name=accepted_run_now_survives_restart_before_first_tick
log="$RUN_EVIDENCE/test.log"
cargo test --manifest-path "$fixture/source/ragon-rs/automations-sched/Cargo.toml" --test scheduler \
    "$test_name" -- --exact > "$log" 2>&1
expect_cargo_pass "$log" "$test_name"
finish_run
