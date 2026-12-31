#!/usr/bin/env bash
# est_minutes=40 needs=none platform=linux scope=shared kit=none tools=cargo,python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6480 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
cd "$fixture/src"
git apply "$RUN_REPO/codex-tests/patches/0030-tests-exec-last-message-write.patch" \
    "$RUN_REPO/codex-tests/patches/0034-tests-exec-schema-bom.patch"
cd codex-rs
cargo test --release -j "${RAGON_RUN_CARGO_JOBS:-4}" -p codex-exec --test all suite::output_schema::exec_output_schema_accepts_a_utf8_bom -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/cargo.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" suite::output_schema::exec_output_schema_accepts_a_utf8_bom
finish_run
