#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,mac,spark scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6110 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
# A compiler cache server started here would keep this run's temporary folder.
export RUSTC_WRAPPER=
for name in run_admits_manual_run_against_standalone_serve_without_ragon_web \
    manual_run_requires_a_single_scheduler_admission; do
    log="$RUN_EVIDENCE/$name.log"
    sh "$RUN_REPO/ragon-rs/automations-cli/test.sh" --test cli "$name" -- --exact 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name" || exit 1
done
finish_run
