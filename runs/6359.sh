#!/usr/bin/env bash
# Tracker #6359: a Discord message replayed by a resumed Gateway after a bridge restart starts no second turn.
# Stand-ins on loopback; no messenger account, model or GPU.
# est_minutes=20 needs=none platform=linux,spark,mac scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6359 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs tests contracts codex-patches/Cargo.lock
cd "$fixture/source/ragon-rs"
# As the release export does: one workspace, the crates' own empty tables dropped, its lockfile.
for manifest in */Cargo.toml; do
    sed '/^\[workspace\]$/d' "$manifest" > "$fixture/manifest" && cat "$fixture/manifest" > "$manifest"
done
printf '[workspace]\nresolver = "2"\nmembers = [%s]\n' '"chat", "signal", "web"' > Cargo.toml
cp ../codex-patches/Cargo.lock Cargo.lock
target=${CARGO_TARGET_DIR:-$fixture/target}
cargo test -j "${CARGO_BUILD_JOBS:-4}" --target-dir "$target" -p ragon-chat --test discord -- a_resumed_gateway_does_not_run 2>&1 | tee "$RUN_EVIDENCE/cargo-0.log"
# By name, so a test that is gone, renamed or ignored cannot pass unnoticed.
for name in a_resumed_gateway_does_not_run_an_already_accepted_message_after_restart; do
    cat "$RUN_EVIDENCE"/cargo-*.log | grep -Fx "test $name ... ok" > /dev/null || { echo "not green: $name"; exit 1; }
done
finish_run
