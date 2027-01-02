#!/usr/bin/env bash
# Tracker #6155. Run the browser regression against the exported workspace.
# est_minutes=15 needs=none platform=linux,spark scope=shared kit=none tools=git,python3.11,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6155 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
cd "$fixture/src/codex-rs"
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    -p ragon-browser --lib -- --exact ext_tools::tests::the_tab_list_follows_the_extensions \
    2>&1 | tee "$RUN_EVIDENCE/browser-1.log"
expect_cargo_pass "$RUN_EVIDENCE/browser-1.log" ext_tools::tests::the_tab_list_follows_the_extensions || exit 1
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    -p ragon-browser --lib -- --exact ext_tools::tests::a_window_closed_behind_the_server_is_opened_again \
    2>&1 | tee "$RUN_EVIDENCE/browser-2.log"
expect_cargo_pass "$RUN_EVIDENCE/browser-2.log" ext_tools::tests::a_window_closed_behind_the_server_is_opened_again || exit 1
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    -p ragon-browser --lib -- --exact ext_tools::tests::a_closed_tab_or_window_does_not_keep_the_tab_limit \
    2>&1 | tee "$RUN_EVIDENCE/browser-3.log"
expect_cargo_pass "$RUN_EVIDENCE/browser-3.log" ext_tools::tests::a_closed_tab_or_window_does_not_keep_the_tab_limit || exit 1
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    -p ragon-browser --lib -- --exact ext_tools::tests::a_window_closed_during_the_conversations_own_call_is_not_forgotten \
    2>&1 | tee "$RUN_EVIDENCE/browser-4.log"
expect_cargo_pass "$RUN_EVIDENCE/browser-4.log" ext_tools::tests::a_window_closed_during_the_conversations_own_call_is_not_forgotten || exit 1
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    -p ragon-browser --lib -- --exact ext_tools::tests::closing_the_last_tab_survives_the_window_closing_before_the_reply \
    2>&1 | tee "$RUN_EVIDENCE/browser-5.log"
expect_cargo_pass "$RUN_EVIDENCE/browser-5.log" ext_tools::tests::closing_the_last_tab_survives_the_window_closing_before_the_reply || exit 1
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    -p ragon-browser --lib -- --exact ext_tools::tests::an_older_close_event_does_not_overwrite_a_fresh_tab_list \
    2>&1 | tee "$RUN_EVIDENCE/browser-6.log"
expect_cargo_pass "$RUN_EVIDENCE/browser-6.log" ext_tools::tests::an_older_close_event_does_not_overwrite_a_fresh_tab_list || exit 1
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    -p ragon-browser --lib -- --exact ext_tools::tests::a_popup_adopted_before_closing_the_listed_tab_stays_visible \
    2>&1 | tee "$RUN_EVIDENCE/browser-7.log"
expect_cargo_pass "$RUN_EVIDENCE/browser-7.log" ext_tools::tests::a_popup_adopted_before_closing_the_listed_tab_stays_visible || exit 1
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    -p ragon-browser --lib -- --exact ext_tools::tests::listing_or_opening_after_the_window_or_last_tab_closed_recovers \
    2>&1 | tee "$RUN_EVIDENCE/browser-8.log"
expect_cargo_pass "$RUN_EVIDENCE/browser-8.log" ext_tools::tests::listing_or_opening_after_the_window_or_last_tab_closed_recovers || exit 1
finish_run
