#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac,spark scope=shared kit=none hosted=true tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6180 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
# This crate builds independently of the launcher workspace.
rm -- "$fixture/source/ragon-rs/Cargo.toml"
name=primary_pin::tests::leave_preserves_a_pin_reclaimed_before_it_locks
cargo test --manifest-path "$fixture/source/ragon-rs/remote-node/Cargo.toml" --lib \
    --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" "$name" -- --exact 2>&1 |
    tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name"
finish_run
