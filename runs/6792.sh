#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux scope=shared kit=none tools=git,cargo
# The one-trace test reads the records after the third turn disconnects.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6792 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
cd "$fixture/src/codex-rs"
test_name=serve::tests::an_accepted_message_is_one_trace_named_beside_the_turn_and_nothing_with_telemetry_off
log="$RUN_EVIDENCE/signal.log"
cargo test --release -p ragon-signal --lib "$test_name" -- --exact 2>&1 | tee "$log"
expect_cargo_pass "$log" "$test_name"
finish_run
