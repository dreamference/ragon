#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo
set -euo pipefail
source "$(dirname "$0")/common.bash"
start_run 5975 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
# The launcher manifest belongs to the exported Codex workspace.
rm -f "$fixture/source/ragon-rs/Cargo.toml"
name=discard_retries_after_worktree_removal_fails
log="$RUN_EVIDENCE/api.log"
cargo test --manifest-path "$fixture/source/ragon-rs/automations-sched/Cargo.toml" \
    -j "${CARGO_BUILD_JOBS:-4}" --test api "$name" -- --exact 2>&1 | tee "$log"
expect_cargo_pass "$log" "$name"
finish_run
