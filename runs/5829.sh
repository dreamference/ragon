#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5829 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
export CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0
jobs=${CARGO_BUILD_JOBS:-4}
cargo test --locked -j "$jobs" --manifest-path ragon-code-rs/Cargo.toml --test index cli_query_handles_closed_stdout \
    2>&1 | tee "$RUN_EVIDENCE/code.log"
expect_cargo_pass "$RUN_EVIDENCE/code.log" cli_query_handles_closed_stdout
cargo test --locked -j "$jobs" --manifest-path ragon-web-rs/Cargo.toml --test commands handles_closed_stdout \
    2>&1 | tee "$RUN_EVIDENCE/web.log"
grep -Fxq 'test search_handles_closed_stdout ... ok' "$RUN_EVIDENCE/web.log"
grep -Fxq 'test fetch_handles_closed_stdout ... ok' "$RUN_EVIDENCE/web.log"
finish_run
