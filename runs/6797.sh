#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# The undo of update rollback removes the copy that a cut-off update left in generations/.update.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6797 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs/update-rollback ragon-rs/watchdog/src || exit 1
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0
name=the_undo_removes_what_a_cut_off_update_left_behind
cargo test --locked --manifest-path "$fixture/source/ragon-rs/update-rollback/Cargo.toml" \
    --test adoption "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/adoption.log"
expect_cargo_pass "$RUN_EVIDENCE/adoption.log" "$name"
finish_run
