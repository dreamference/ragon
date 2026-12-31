#!/usr/bin/env bash
# Tracker #6719: a Night Shift run that cannot write a task's last status says so and does not report the task as
# finished. A stand-in agent makes the write fail; no model or GPU.
# est_minutes=30 needs=none platform=linux scope=shared kit=none tools=git,python3,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6719 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
name=night_run::tests::a_failed_status_write_is_not_reported_as_done
(
    cd "$fixture/src/codex-rs"
    cargo test -p ragon-launcher --lib -j "${RAGON_RUN_JOBS:-4}" --target-dir "${RUN_TARGET_DIR:-$fixture/target}" \
        "$name" -- --exact --nocapture
) 2>&1 | tee "$RUN_EVIDENCE/$name.log"
expect_cargo_pass "$RUN_EVIDENCE/$name.log" "$name"
finish_run
