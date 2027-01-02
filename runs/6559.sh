#!/usr/bin/env bash
# est_minutes=25 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6559 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python Pillow 'tzlocal>=5.0'
export_codex
(cd "$fixture/source" && python3 - "$fixture/src" <<'PY'
from dreamference.runner.codex_test_runner import CodexTestRunner
import sys

CodexTestRunner.reset_workspace_version(sys.argv[1])
sys.exit(0 if CodexTestRunner.apply_test_overlay(sys.argv[1]) else 1)
PY
)
cd "$fixture/src/codex-rs"
export CODEX_SKIP_BWRAP_BUILD=1
name=client::tests::network_policy_tests::policy_requests_use_process_decider_and_cancel_on_unregister
cargo test --release -p codex-exec-server --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name"
finish_run
