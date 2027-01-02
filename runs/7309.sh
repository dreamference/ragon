#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,tar
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
start_run 7309 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source --exclude=ragon-rs/Cargo.toml ragon-rs
cd "$fixture/source/ragon-rs/web"
name=phone_push::tests::concurrent_first_use_keeps_the_same_notification_key
cargo test -j "${CARGO_BUILD_JOBS:-4}" --lib -- --exact "$name" 2>&1 |
    tee "$RUN_EVIDENCE/cargo.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" "$name"
finish_run
