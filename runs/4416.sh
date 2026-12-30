#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4416 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs/monitor ragon-rs/safegit ragon-rs/node-locator
test_name=notify_continues_after_an_unavailable_interpreter
cargo test --manifest-path "$fixture/source/ragon-rs/monitor/Cargo.toml" -j 4 \
    --test commands "$test_name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/notifier.log"
expect_cargo_pass "$RUN_EVIDENCE/notifier.log" "$test_name"
finish_run
