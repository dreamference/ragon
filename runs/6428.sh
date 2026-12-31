#!/usr/bin/env bash
# est_minutes=40 needs=none platform=linux scope=shared kit=none tools=cargo,python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6428 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
cd "$fixture/src"
cd codex-rs
cargo test --release -j "${RAGON_RUN_CARGO_JOBS:-4}" -p ragon-launcher --lib skills::tests::search_reports_unavailable_when_all_catalogues_fail -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/cargo.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" skills::tests::search_reports_unavailable_when_all_catalogues_fail
finish_run
