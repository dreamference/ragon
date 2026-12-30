#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5638 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
cd "$fixture/src/codex-rs"
export CARGO_INCREMENTAL=0 CARGO_PROFILE_CI_TEST_DEBUG=false
name=signal_missing_setup_points_to_supported_recovery
env -u RAGON_API_KEY cargo test --profile ci-test -j "${CARGO_BUILD_JOBS:-6}" \
    -p ragon-launcher --test auth_commands -- --exact "$name" 2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name"
finish_run
