#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6251 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0
name=config::tests::user_memory_ceilings_apply_with_repository_settings
cargo test --locked -j "${CARGO_BUILD_JOBS:-4}" --manifest-path ragon-code-rs/Cargo.toml \
    --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/code.log"
expect_cargo_pass "$RUN_EVIDENCE/code.log" "$name"
finish_run
