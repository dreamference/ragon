#!/usr/bin/env bash
# Tracker #6142. Run the browser regression against the exported workspace.
# est_minutes=15 needs=none platform=mac scope=platform-specific kit=none tools=git,python3.11,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6142 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
cd "$fixture/src/codex-rs"
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    -p ragon-browser --lib -- --exact turn::tests::a_turn_in_a_long_home_folder_gets_a_socket_that_can_be_opened \
    2>&1 | tee "$RUN_EVIDENCE/browser-1.log"
expect_cargo_pass "$RUN_EVIDENCE/browser-1.log" turn::tests::a_turn_in_a_long_home_folder_gets_a_socket_that_can_be_opened || exit 1
finish_run
