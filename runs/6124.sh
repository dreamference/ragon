#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6124 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs/delegate ragon-rs/airgapped ragon-rs/safegit
name=task::tests::take_slot_reclaims_dead_pid_and_stale_empty_slot_files
log="$RUN_EVIDENCE/cargo.log"
cargo test --manifest-path "$fixture/source/ragon-rs/delegate/Cargo.toml" \
    --lib "$name" -- --exact 2>&1 | tee "$log"
expect_cargo_pass "$log" "$name"
finish_run
