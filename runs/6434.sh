#!/usr/bin/env bash
# est_minutes=9 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6434 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
# The launcher manifest belongs to the patched workspace, outside this standalone test.
rm -- "$fixture/source/ragon-rs/Cargo.toml"
name=browser_work_open_large_saved_thread_keeps_connection
log="$RUN_EVIDENCE/cargo.log"
CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 cargo test --manifest-path "$fixture/source/ragon-rs/web/Cargo.toml" \
    -j "${CARGO_BUILD_JOBS:-4}" --test server "$name" -- --exact 2>&1 | tee "$log"
expect_cargo_pass "$log" "$name"
finish_run
