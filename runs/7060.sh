#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# Tracker #7060: discovery inspects kept loaded threads once per attachment.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 7060 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs contracts
rm -f "$fixture/source/ragon-rs/Cargo.toml"
name=a_kept_loaded_thread_is_inspected_once_per_attachment
cargo test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$fixture/source/ragon-rs/sync/Cargo.toml" \
    --test live "$name" -- --exact > "$RUN_EVIDENCE/live.log" 2>&1 ||
    { tail -n 30 "$RUN_EVIDENCE/live.log"; exit 1; }
expect_cargo_pass "$RUN_EVIDENCE/live.log" "$name"
finish_run
