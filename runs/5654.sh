#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5654 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs contracts || exit 1
cd "$fixture/source"
rm ragon-rs/Cargo.toml
for name in delete_during_active_run_has_no_post_delete_effects deletion_before_admission_prevents_launch; do
    log="$RUN_EVIDENCE/$name.log"
    CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 \
        cargo test --jobs "${CARGO_BUILD_JOBS:-4}" --manifest-path ragon-rs/automations-sched/Cargo.toml \
        --test scheduler "$name" -- --exact >"$log" 2>&1 || { tail -n 40 "$log"; exit 1; }
    expect_cargo_pass "$log" "$name"
    tail -n 12 "$log"
done
finish_run
