#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark scope=shared kit=none tools=cargo
# The app-server queue event drives a Signal bridge and its progress clock.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5776 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
name=bridge::tests::messages_delivery_shows_the_queue_position_once
cargo test --manifest-path ragon-rs/signal/Cargo.toml --lib "$name" -- --exact | tee "$RUN_EVIDENCE/tests.log"
grep -Fq "test $name ... ok" "$RUN_EVIDENCE/tests.log"
finish_run
