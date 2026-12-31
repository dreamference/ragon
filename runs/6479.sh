#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6479 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0
name=index::tests::write_cbmignore_preserves_user_bytes
cargo test --locked -j "${CARGO_BUILD_JOBS:-4}" --manifest-path ragon-code-rs/Cargo.toml \
    --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/code.log"
expect_cargo_pass "$RUN_EVIDENCE/code.log" "$name"
finish_run
