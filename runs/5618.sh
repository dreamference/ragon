#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=platform-specific kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5618 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
cd "$fixture/src/codex-rs"
export CARGO_INCREMENTAL=0 CARGO_PROFILE_CI_TEST_DEBUG=false
name=node_update::tests::check_pages_recognizes_running_night_worker
cargo test --profile ci-test -p ragon-launcher --lib -j "${CARGO_BUILD_JOBS:-4}" "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/night-worker.log"
expect_cargo_pass "$RUN_EVIDENCE/night-worker.log" "$name"
finish_run
