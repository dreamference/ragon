#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark scope=shared kit=none tools=cargo
# Tracker #7061: unchanged archives avoid repeated hashing, with full validation before deletion.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 7061 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs contracts
rm -f "$fixture/source/ragon-rs/Cargo.toml"
name=unchanged_pending_archives_do_not_read_the_whole_family_each_cycle
cargo test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$fixture/source/ragon-rs/sync/Cargo.toml" \
    --test sync "$name" -- --exact > "$RUN_EVIDENCE/sync.log" 2>&1 ||
    { tail -n 30 "$RUN_EVIDENCE/sync.log"; exit 1; }
expect_cargo_pass "$RUN_EVIDENCE/sync.log" "$name"
finish_run
