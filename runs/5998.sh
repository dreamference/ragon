#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac,spark scope=shared kit=none hosted=true tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5998 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cargo test --manifest-path "$RUN_REPO/ragon-rs/supervisor/Cargo.toml" --lib \
    --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    a_replayed_adoption_recovers_a_partly_committed_generation
finish_run
