#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux scope=shared kit=none tools=python3,cargo
set -eu
source "${RUN_REPO:?}/runs/common.bash"
start_run 6551 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
test_name=ledger::tests::long_paths_do_not_crowd_out_failures_and_the_test_result
log="$RUN_EVIDENCE/test.log"
(cd "$fixture/src/codex-rs" &&
    cargo test -p ragon-launcher --lib -j "${RAGON_RUN_JOBS:-4}" "$test_name" -- --exact) > "$log" 2>&1
expect_cargo_pass "$log" "$test_name"
finish_run
