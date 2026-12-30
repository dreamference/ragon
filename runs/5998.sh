#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac,spark scope=shared kit=none hosted=true tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5998 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
# This crate builds independently of the launcher workspace.
rm -- "$fixture/source/ragon-rs/Cargo.toml"
name=model_inbox::tests::a_replayed_adoption_recovers_a_partly_committed_generation
cargo test --manifest-path "$fixture/source/ragon-rs/supervisor/Cargo.toml" --lib \
    --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" "$name" -- --exact 2>&1 |
    tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name"
finish_run
