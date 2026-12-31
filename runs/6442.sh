#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux scope=shared kit=none tools=cargo,python3,git
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6442 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
export_codex
run_test() {
    local log="$RUN_EVIDENCE/${1##*::}.log"
    (cd "$fixture/src/codex-rs" && CARGO_TARGET_DIR="$fixture/target" cargo test -p ragon-launcher --lib "$1" -- --exact) 2>&1 | tee "$log" || return 1
    expect_cargo_pass "$log" "$1"
}
run_test worktree::tests::write_mode_preserves_inline_desktop_settings || exit 1
run_test worktree::tests::an_empty_worktree_variable_is_not_a_setting || exit 1
finish_run
