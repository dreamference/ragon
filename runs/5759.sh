#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux scope=shared kit=none
set -eu
source "$(dirname "$0")/common.bash"
start_run 5759 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cargo test --manifest-path "$RUN_REPO/ragon-rs/automations-sched/Cargo.toml" --test api \
    moved_source_repo_preserves_worktree_result_actions -- --exact > "$RUN_EVIDENCE/api.log" 2>&1
finish_run
