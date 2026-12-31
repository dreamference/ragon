#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=cargo,tar
# Exercise the Mac power restore with recorded settings and a stand-in for pmset.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6284 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
# The launcher manifest needs the Codex workspace. Copy only the standalone crate and its inputs.
copy_source ragon-rs/supervisor ragon-rs/airgapped ragon-rs/log ragon-rs/safegit ragon-rs/node-package ragon-rs/vectors ragon-rs/telemetry-store
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0
test_name=macos_power::tests::a_failed_restore_keeps_the_saved_values
cargo test --manifest-path "$fixture/source/ragon-rs/supervisor/Cargo.toml" --lib --jobs "${CARGO_BUILD_JOBS:-4}" \
    -- --exact "$test_name" 2>&1 | tee "$RUN_EVIDENCE/test.log"
expect_cargo_pass "$RUN_EVIDENCE/test.log" "$test_name"
finish_run
