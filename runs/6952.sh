#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,mac scope=shared tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6952 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
mkdir "$fixture/source"
tar -cf - --exclude='./Cargo.toml' --exclude=target -C "$RUN_REPO/ragon-rs" . |
    tar -xf - -C "$fixture/source"
manifest="$fixture/source/node-monitor/Cargo.toml"
startup=store::tests::startup_waits_for_a_reader_before_switching_to_wal
history=history_commands_read_without_switching_the_database_to_wal
cargo test --manifest-path "$manifest" -j "${CARGO_BUILD_JOBS:-4}" \
    --lib "$startup" -- --exact | tee "$RUN_EVIDENCE/startup.log"
expect_cargo_pass "$RUN_EVIDENCE/startup.log" "$startup"
cargo test --manifest-path "$manifest" -j "${CARGO_BUILD_JOBS:-4}" \
    --test store_open "$history" -- --exact | tee "$RUN_EVIDENCE/history.log"
expect_cargo_pass "$RUN_EVIDENCE/history.log" "$history"
finish_run
