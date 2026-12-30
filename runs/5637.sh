#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5637 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ragon-rs
rm "$fixture/source/ragon-rs/Cargo.toml"

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
test_name=sync_live::tests::expired_waiting_messages_do_not_fill_queue_after_restart
cargo test --manifest-path "$fixture/source/ragon-rs/web/Cargo.toml" --lib "$test_name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$test_name"
finish_run
