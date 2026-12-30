#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5903 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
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
export RUST_MIN_STACK=8388608
name=terminal_probe::imp::tests::delayed_inline_cursor_reply_does_not_overwrite_scrollback
cargo test --profile ci-test -p codex-tui --lib -- --exact "$name" 2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name" || exit 1
finish_run
