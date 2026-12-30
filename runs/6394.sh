#!/bin/bash
# est_minutes=6 needs=none platform=linux,mac,spark scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6394 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
rm "$fixture/source/ragon-rs/Cargo.toml"
name=resume_excludes_occurrence_between_last_paused_tick_and_resume
log="$RUN_EVIDENCE/scheduler.log"
cargo test --manifest-path "$fixture/source/ragon-rs/automations-sched/Cargo.toml" --test scheduler \
    "$name" -- --exact > "$log" 2>&1
expect_cargo_pass "$log" "$name"
finish_run
