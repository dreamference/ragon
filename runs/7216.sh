#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,mac scope=shared tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7216 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
mkdir "$fixture/source"
tar -cf - --exclude=target -C "$RUN_REPO/ragon-rs" . |
    tar -xf - -C "$fixture/source"
rm -- "$fixture/source/Cargo.toml"
test_name=notice_add_creates_the_store_on_first_use
cargo test --manifest-path "$fixture/source/node-monitor/Cargo.toml" --test notices_cli \
    -j "${CARGO_BUILD_JOBS:-4}" "$test_name" -- --exact |
    tee "$RUN_EVIDENCE/7216.log"
expect_cargo_pass "$RUN_EVIDENCE/7216.log" "$test_name"
finish_run
