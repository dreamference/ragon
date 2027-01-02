#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3,cargo,git
# covers: a tool an MCP server adds and announces is offered on the next turn, by the same server process
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5849 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
(cd "$fixture/source" && HOME="$fixture" python3 - "$fixture/src" <<'PYTHON')
import sys

from dreamference.runner.codex_test_runner import CodexTestRunner

CodexTestRunner.reset_workspace_version(sys.argv[1])
if not CodexTestRunner.apply_test_overlay(sys.argv[1]):
    sys.exit("Could not apply the test patches")
PYTHON
cd "$fixture/src/codex-rs"
export CARGO_INCREMENTAL=0 CARGO_PROFILE_CI_TEST_DEBUG=false CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
for name in tool_list_changed_refreshes_the_active_catalog \
    a_late_list_of_tools_does_not_replace_a_newer_one; do
    log=$RUN_EVIDENCE/$name.log
    cargo test --profile ci-test -p codex-mcp --lib -- --exact "connection_manager::tests::$name" 2>&1 | tee "$log"
    expect_cargo_pass "$log" "connection_manager::tests::$name"
done
finish_run
