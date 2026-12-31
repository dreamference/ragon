#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,python3.11
# #5992: an unknown session name against the built exec.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5992 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export RUSTC_WRAPPER= CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
prepare_run_python Pillow 'tzlocal>=5.0' || exit 1
export_codex || exit 1
# The tests for Codex's own suite are carried as patches beside the product's.
(cd "$fixture/source" && python3 -c 'import sys
from dreamference.runner.codex_test_runner import CodexTestRunner
sys.exit(0 if CodexTestRunner.apply_test_overlay(sys.argv[1]) else 1)' "$fixture/src") || exit 1
cd "$fixture/src/codex-rs"
name=suite::resume::explicit_missing_name_reports_error
env -u CODEX_SANDBOX_NETWORK_DISABLED cargo test -p codex-exec --test all "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name" || exit 1
finish_run
