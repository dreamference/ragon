#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,mac scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5550 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
cd "$fixture/src/codex-rs"
name=opens_installed_macos_bundle_with_remote_sessions_off
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" -p ragon-launcher --lib "app::tests::$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/test.log"
expect_cargo_pass "$RUN_EVIDENCE/test.log" "app::tests::$name"
finish_run
