#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# A failed service stop leaves update rollback in retryable Held state instead of permanent Repair.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6090 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs/update-rollback ragon-rs/watchdog/src || exit 1
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0
name=a_failed_stop_recovers_at_the_next_boot_without_entering_repair
cargo test --locked --manifest-path "$fixture/source/ragon-rs/update-rollback/Cargo.toml" \
    --test rollback "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/rollback.log"
expect_cargo_pass "$RUN_EVIDENCE/rollback.log" "$name"
finish_run
