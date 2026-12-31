#!/usr/bin/env bash
# Tracker #6327: /stop and a time limit end the commands of the stopped turn (messengers, a following device, a heartbeat) and no others.
# Stand-ins on loopback; no messenger account, model or GPU.
# est_minutes=30 needs=none platform=linux,spark,mac scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6327 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs tests contracts codex-patches/Cargo.lock
cd "$fixture/source/ragon-rs"
# As the release export does: one workspace, the crates' own empty tables dropped, its lockfile.
for manifest in */Cargo.toml; do
    sed '/^\[workspace\]$/d' "$manifest" > "$fixture/manifest" && cat "$fixture/manifest" > "$manifest"
done
printf '[workspace]\nresolver = "2"\nmembers = [%s]\n' '"chat", "signal", "web", "sync", "automations-runner"' > Cargo.toml
cp ../codex-patches/Cargo.lock Cargo.lock
target=${CARGO_TARGET_DIR:-$fixture/target}
cargo test -j "${CARGO_BUILD_JOBS:-4}" --target-dir "$target" -p ragon-chat --test discord -- stop_ends_the_command 2>&1 | tee "$RUN_EVIDENCE/cargo-0.log"
cargo test -j "${CARGO_BUILD_JOBS:-4}" --target-dir "$target" -p ragon-signal --lib -- stop_ends_the_command 2>&1 | tee "$RUN_EVIDENCE/cargo-1.log"
cargo test -j "${CARGO_BUILD_JOBS:-4}" --target-dir "$target" -p ragon-sync --test live -- a_stop_from_a_following 2>&1 | tee "$RUN_EVIDENCE/cargo-2.log"
cargo test -j "${CARGO_BUILD_JOBS:-4}" --target-dir "$target" -p ragon-automations-runner --test runner -- a_heartbeats_time_limit_ends 2>&1 | tee "$RUN_EVIDENCE/cargo-3.log"
# By name, so a test that is gone, renamed or ignored cannot pass unnoticed.
for name in stop_ends_the_command_of_the_stopped_turn_only serve::tests::stop_ends_the_command_of_the_stopped_turn_only a_stop_from_a_following_device_ends_the_command_of_the_stopped_turn_only a_heartbeats_time_limit_ends_the_command_of_its_turn_only; do
    cat "$RUN_EVIDENCE"/cargo-*.log | grep -Fx "test $name ... ok" > /dev/null || { echo "not green: $name"; exit 1; }
done
finish_run
