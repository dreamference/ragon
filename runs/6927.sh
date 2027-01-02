#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3,cargo,git
# covers: a patch the executor's sandbox refuses, with the target file left untouched, asks for approval.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6927 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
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
name=suite::unified_exec_process_events::exec_command_consumes_pushed_remote_process_events::foreign_windows_direct_patch_denial_requests_approval
log=$RUN_EVIDENCE/tests.log
cargo test --profile ci-test -p codex-core --test all -- --exact "$name" --show-output 2>&1 | tee "$log"
expect_cargo_pass "$log" "$name"
finish_run
