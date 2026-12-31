#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux scope=shared kit=none tools=cargo,python3,git
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5962 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
export_codex
run_test() {
    local log="$RUN_EVIDENCE/${1##*::}.log"
    (cd "$fixture/src/codex-rs" && CARGO_TARGET_DIR="$fixture/target" cargo test -p ragon-launcher --lib "$1" -- --exact) 2>&1 | tee "$log" || return 1
    expect_cargo_pass "$log" "$1"
}
run_test guard::tests::an_untested_new_untracked_file_is_held || exit 1
run_test guard::tests::an_untested_new_file_with_a_non_ascii_name_is_held || exit 1
run_test guard::tests::an_untested_change_to_a_file_with_a_non_ascii_name_is_held || exit 1
run_test guard::tests::an_untested_change_to_files_whose_names_git_quotes_is_held || exit 1
finish_run
