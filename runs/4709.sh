#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4709 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs
rm -f "$fixture/source/ragon-rs/Cargo.toml"
name=sidecar::radix_plus_tests::control_sidecar_refuses_other_actions_and_reports_a_missing_program
cargo test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$fixture/source/ragon-rs/chat/Cargo.toml" \
    --lib "$name" -- --exact > "$RUN_EVIDENCE/chat.log" 2>&1 ||
    { tail -n 30 "$RUN_EVIDENCE/chat.log"; exit 1; }
expect_cargo_pass "$RUN_EVIDENCE/chat.log" "$name"
finish_run
