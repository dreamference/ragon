#!/usr/bin/env bash
# est_minutes=45 needs=none platform=linux,spark scope=shared kit=none tools=python3,cargo,git
# covers: an edit cut by a crash is in the reopened session with its files and a note, in a thread
# of the older history mode too, also once that thread is migrated, and the model is told that it may be partly applied.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6106 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
(cd "$fixture/source" && HOME="$fixture" python3 - "$fixture/src" <<'PYTHON')
import sys

from dreamference.runner.codex_test_runner import CodexTestRunner

CodexTestRunner.reset_workspace_version(sys.argv[1])
if not CodexTestRunner.apply_test_overlay(sys.argv[1]):
    sys.exit("Could not apply the test patches")
PYTHON
cd "$fixture/src/codex-rs"
export RAGON_UPSTREAM_TESTS=1 CARGO_INCREMENTAL=0 CARGO_PROFILE_CI_TEST_DEBUG=false CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
# With them Codex panics on the call that the test of the model's message sends.
export CARGO_PROFILE_CI_TEST_DEBUG_ASSERTIONS=false RUST_MIN_STACK=8388608
check() {
    local crate=$1 name=$2 log=$RUN_EVIDENCE/${2##*::}.log
    cargo test --profile ci-test -p "$crate" --lib -- --exact "$name" 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name"
}
check codex-core context_manager::history::tests::an_edit_without_an_output_tells_the_model_it_may_be_partly_applied || exit 1
check codex-thread-store local::thread_history_materialization::tests::an_edit_that_never_completed_is_in_the_reopened_history || exit 1
check codex-thread-store local::pending_thread_metadata_tests::an_edit_that_never_completed_is_in_the_reopened_legacy_history || exit 1
check codex-thread-store local::rollout_migration::tests::migration_keeps_an_edit_that_never_completed || exit 1
check codex-thread-store local::rollout_migration::tests::migration_keeps_a_late_start_of_an_edit_across_a_rollback || exit 1
check codex-tui chatwidget::tests::history_replay::replayed_edit_that_was_cut_names_its_file_and_says_so || exit 1
finish_run
