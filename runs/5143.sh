#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5143 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source --exclude=ragon-rs/Cargo.toml ragon-rs || exit 1
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
test_name=two_program_test_runs_can_share_a_host
cargo test --manifest-path "$fixture/source/ragon-rs/watchdog/Cargo.toml" --test program \
    "$test_name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/program.log"
expect_cargo_pass "$RUN_EVIDENCE/program.log" "$test_name"
finish_run
