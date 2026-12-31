#!/usr/bin/env bash
# est_minutes=40 needs=none platform=linux scope=shared kit=none tools=cargo,python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6477 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
cd "$fixture/src"
git apply "$RUN_REPO/codex-tests/patches/0033-tests-exec-closed-stdout.patch"
cd codex-rs
cargo test --release -j "${RAGON_RUN_CARGO_JOBS:-4}" -p codex-exec --test all suite::closed_stdout::a_closed_event_reader_ends_the_json_stream_without_a_panic -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/cargo.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" suite::closed_stdout::a_closed_event_reader_ends_the_json_stream_without_a_panic
finish_run
