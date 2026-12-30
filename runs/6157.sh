#!/usr/bin/env bash
# Tracker #6157. Run the browser regression against the exported workspace.
# est_minutes=15 needs=none platform=linux,spark scope=shared kit=none tools=git,python3.11,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6157 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
cd "$fixture/src/codex-rs"
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    -p ragon-browser --lib -- --exact ext_broker::tests::a_conversation_whose_server_ended_loses_its_window \
    2>&1 | tee "$RUN_EVIDENCE/browser-1.log"
expect_cargo_pass "$RUN_EVIDENCE/browser-1.log" ext_broker::tests::a_conversation_whose_server_ended_loses_its_window || exit 1
finish_run
