#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5824 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex
cd "$fixture/src/codex-rs"
name=advise::tests::advisor_notice_reports_skipped_registration
cargo test --profile ci-test -p ragon-launcher --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/advisor.log"
expect_cargo_pass "$RUN_EVIDENCE/advisor.log" "$name"
finish_run
