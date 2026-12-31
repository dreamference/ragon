#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=shared tools=cargo,python3.11
set -euo pipefail
cd "${RUN_REPO:?}"
source runs/common.bash
start_run 6514 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
cd "$fixture/src/codex-rs"
name=missing_night_task_fails_in_the_shell
cargo test --profile ci-test -p ragon-launcher --test launcher_entry -j "${CARGO_BUILD_JOBS:-4}" \
    -- --exact "$name" 2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name"
finish_run
