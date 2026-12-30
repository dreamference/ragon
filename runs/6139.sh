#!/usr/bin/env bash
# Tracker #6139. Run the browser regression against the exported workspace.
# est_minutes=15 needs=none platform=linux,spark scope=shared kit=none tools=git,python3.11,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6139 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
cd "$fixture/src/codex-rs"
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    -p ragon-browser --lib -- --exact devtools::tests::a_dialog_in_the_agents_own_browser_is_dismissed_and_never_confirmed \
    2>&1 | tee "$RUN_EVIDENCE/browser-1.log"
expect_cargo_pass "$RUN_EVIDENCE/browser-1.log" devtools::tests::a_dialog_in_the_agents_own_browser_is_dismissed_and_never_confirmed || exit 1
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    -p ragon-browser --lib -- --exact devtools::tests::a_dismissal_counts_only_when_the_browser_accepts_it \
    2>&1 | tee "$RUN_EVIDENCE/browser-2.log"
expect_cargo_pass "$RUN_EVIDENCE/browser-2.log" devtools::tests::a_dismissal_counts_only_when_the_browser_accepts_it || exit 1
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    -p ragon-browser --lib -- --exact read_tools::airgap_layers_tests::a_dismissed_dialog_is_reported_without_the_pages_words \
    2>&1 | tee "$RUN_EVIDENCE/browser-3.log"
expect_cargo_pass "$RUN_EVIDENCE/browser-3.log" read_tools::airgap_layers_tests::a_dismissed_dialog_is_reported_without_the_pages_words || exit 1
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    -p ragon-browser --lib -- --exact read_tools::tests::a_dialog_that_stayed_open_is_named_again_on_the_next_call \
    2>&1 | tee "$RUN_EVIDENCE/browser-4.log"
expect_cargo_pass "$RUN_EVIDENCE/browser-4.log" read_tools::tests::a_dialog_that_stayed_open_is_named_again_on_the_next_call || exit 1
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    -p ragon-browser --lib -- --exact read_tools::tests::a_dismissal_without_an_answer_keeps_the_way_out_in_the_result \
    2>&1 | tee "$RUN_EVIDENCE/browser-5.log"
expect_cargo_pass "$RUN_EVIDENCE/browser-5.log" read_tools::tests::a_dismissal_without_an_answer_keeps_the_way_out_in_the_result || exit 1
finish_run
