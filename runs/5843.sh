#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3,cargo,git
# covers: a stdio MCP server that ended, or whose first start timed out, is back on the next turn; a healthy one stays
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5843 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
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
for name in a_stdio_server_that_ended_is_back_on_a_later_turn \
    a_stdio_server_that_timed_out_is_back_on_a_later_turn \
    a_stdio_server_starts_again_when_its_predecessor_is_gone \
    an_executor_server_starts_again_only_when_its_end_is_confirmed; do
    log=$RUN_EVIDENCE/$name.log
    cargo test --profile ci-test -p codex-mcp --lib -- --exact "connection_manager::tests::$name" 2>&1 | tee "$log"
    expect_cargo_pass "$log" "connection_manager::tests::$name"
done
finish_run
