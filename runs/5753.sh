#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux scope=shared kit=none
set -eu
source "$(dirname "$0")/common.bash"
start_run 5753 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cargo test --manifest-path "$RUN_REPO/ragon-rs/automations-sched/Cargo.toml" --test scheduler \
    multi_project_firing_runs_each_existing_project_in_order -- --exact > "$RUN_EVIDENCE/scheduler.log" 2>&1
finish_run
