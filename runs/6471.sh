#!/usr/bin/env bash
# est_minutes=50 needs=none platform=linux scope=shared kit=none tools=cargo,python3,git,patch
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6471 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
export_codex
(cd "$fixture/src" && patch -p1 --fuzz=0 -s < "$fixture/source/codex-tests/patches/0094-tests-light-theme-contrast.patch")
log="$RUN_EVIDENCE/6471.log"
(cd "$fixture/src/codex-rs" && CARGO_TARGET_DIR="$fixture/target" cargo test -p codex-tui --lib markdown_render::markdown_render_tests::light_reply_table_and_code_text_meet_contrast -- --exact) 2>&1 | tee "$log"
expect_cargo_pass "$log" markdown_render::markdown_render_tests::light_reply_table_and_code_text_meet_contrast
finish_run
