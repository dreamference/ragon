#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5678 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
git -C "$fixture/src" apply "$RUN_REPO/codex-tests/patches/0030-tests-exec-last-message-write.patch"
cd "$fixture/src/codex-rs"
export RAGON_UPSTREAM_TESTS=1 CARGO_INCREMENTAL=0 CARGO_PROFILE_CI_TEST_DEBUG=false
export CARGO_PROFILE_CI_TEST_STRIP=debuginfo CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}" RUST_MIN_STACK=8388608
cargo test --profile ci-test -p codex-exec --test all -- --exact "suite::output_schema::exec_last_message_write_failure_text" 2>&1 | tee "$RUN_EVIDENCE/exec_last_message_write_failure_text.log"
expect_cargo_pass "$RUN_EVIDENCE/exec_last_message_write_failure_text.log" "suite::output_schema::exec_last_message_write_failure_text"
cargo test --profile ci-test -p codex-exec --test all -- --exact "suite::output_schema::exec_last_message_write_failure_json" 2>&1 | tee "$RUN_EVIDENCE/exec_last_message_write_failure_json.log"
expect_cargo_pass "$RUN_EVIDENCE/exec_last_message_write_failure_json.log" "suite::output_schema::exec_last_message_write_failure_json"
finish_run
