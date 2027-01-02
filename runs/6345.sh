#!/usr/bin/env bash
# est_minutes=45 needs=none platform=linux,spark scope=shared kit=none tools=python3,cargo,git
# Each test kills its own app-server after a reply of two deltas, then reads the reopened thread.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6345 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1

(cd "$fixture/source" && HOME="$fixture" python3 - "$fixture/src" <<'PYTHON'
import sys

from dreamference.runner.codex_test_runner import CodexTestRunner

CodexTestRunner.reset_workspace_version(sys.argv[1])
if not CodexTestRunner.apply_test_overlay(sys.argv[1]):
    sys.exit("Could not apply the test patches")
PYTHON
) || exit 1

cd "$fixture/src/codex-rs"
export RAGON_UPSTREAM_TESTS=1 CARGO_INCREMENTAL=0 CARGO_PROFILE_CI_TEST_DEBUG=false
# The integration harness uses an app-server flag gated on debug assertions.
export CARGO_PROFILE_CI_TEST_DEBUG_ASSERTIONS=true RUST_MIN_STACK=8388608
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
for name in resume_after_crash_retains_visible_assistant_prefix \
    resume_after_immediate_crash_retains_every_shown_piece_and_continues \
    reopening_after_stop_retains_visible_assistant_prefix completed_reply_replaces_its_checkpoint; do
    log="$RUN_EVIDENCE/$name.log" name=suite::v2::thread_resume::$name
    cargo test --profile ci-test -p codex-app-server --test all -- --exact "$name" 2>&1 | tee "$log" ||
        exit 1
    expect_cargo_pass "$log" "$name" || exit 1
done
finish_run
