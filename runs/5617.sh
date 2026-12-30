#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,cargo,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5617 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex
cd "$fixture/src/codex-rs"
name=worktree::tests::record_write_failure_does_not_orphan_worktree
cargo test --profile ci-test -p ragon-launcher --lib -- "$name" --exact 2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name"
finish_run
