#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6512 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
export_codex
(cd "$fixture/source" && HOME="$fixture" python3 - "$fixture/src" <<'PYTHON'
import sys

from dreamference.runner.codex_test_runner import CodexTestRunner

CodexTestRunner.reset_workspace_version(sys.argv[1])
if not CodexTestRunner.apply_test_overlay(sys.argv[1]):
    sys.exit("Could not apply the test patches")
PYTHON
)
cd "$fixture/src/codex-rs"
export RAGON_UPSTREAM_TESTS=1 CARGO_INCREMENTAL=0 CARGO_PROFILE_CI_TEST_DEBUG=false
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}" RUST_MIN_STACK=8388608
name=tooltips::keybinding_tests::startup_tips_name_only_offered_commands
cargo test --profile ci-test -p codex-tui --lib -- --exact "$name" 2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name"
finish_run
