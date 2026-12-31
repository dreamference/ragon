#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5976 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
copy_source ragon-rs
# The crate builds outside the Codex workspace, whose manifest this one inherits from.
rm "$fixture/source/ragon-rs/Cargo.toml"
run_test() {
    local log="$RUN_EVIDENCE/${2##*::}.log"
    CARGO_TARGET_DIR="$fixture/target" cargo test --manifest-path "$fixture/source/ragon-rs/$1/Cargo.toml" $3 "$2" -- --exact 2>&1 | tee "$log" || return 1
    expect_cargo_pass "$log" "$2"
}
run_test sync a_rebuilt_hub_gets_the_new_turns_of_a_synced_thread "--test sync" || exit 1
run_test sync a_rebuilt_hub_takes_a_continued_thread_without_its_original "--test sync" || exit 1
run_test web sync_store::tests::a_continuation_of_a_deleted_thread_is_still_refused --lib || exit 1
run_test web sync_store::tests::a_withdrawn_thread_is_not_asked_for_again_from_the_start --lib || exit 1
finish_run
