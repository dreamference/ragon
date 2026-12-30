#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6131 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
cd "$fixture/src/codex-rs"
name=an_adapter_that_fails_to_start_is_started_once_it_answers
log="$RUN_EVIDENCE/cargo.log"
cargo test --profile ci-test -p ragon-chat --test link "$name" -- --exact 2>&1 | tee "$log"
expect_cargo_pass "$log" "$name"
finish_run
