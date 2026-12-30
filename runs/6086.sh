#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux scope=platform-specific kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6086 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
cd "$fixture/src/codex-rs"
name=cli::tests::linux_web_start_fails_when_service_never_becomes_ready
log="$RUN_EVIDENCE/cargo.log"
cargo test --profile ci-test -p ragon-web-server --lib "$name" -- --exact 2>&1 | tee "$log"
expect_cargo_pass "$log" "$name"
finish_run
