#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,mac scope=shared kit=none tools=git,cargo
# covers: a conversation's Airgapped level: changed and reported per conversation on Linux, refused and still off on macOS.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5236 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
cd "$fixture/src/codex-rs"
export CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
name=airgapped_with_a_thread_reports_that_sessions_level
cargo test --release -p ragon-launcher --test launcher_entry -- --exact "$name" 2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name" || exit 1
finish_run
