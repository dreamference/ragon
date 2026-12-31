#!/usr/bin/env bash
# Tracker #6158. Run the browser regression against the exported workspace.
# est_minutes=15 needs=none platform=linux,spark scope=platform-specific kit=none tools=git,python3.11,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6158 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
cd "$fixture/src/codex-rs"
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    -p ragon-browser --lib -- --exact read_tools::airgap_layers_tests::the_snap_launcher_is_never_chosen_as_the_clean_browser \
    2>&1 | tee "$RUN_EVIDENCE/browser-1.log"
expect_cargo_pass "$RUN_EVIDENCE/browser-1.log" read_tools::airgap_layers_tests::the_snap_launcher_is_never_chosen_as_the_clean_browser || exit 1
finish_run
