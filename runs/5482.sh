#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5482 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ragon-rs/desk ragon-rs/safegit ragon-rs/airgapped ragon-rs/vectors
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0
name=undo::tests::undo_restores_or_explains_read_only_protection
log="$RUN_EVIDENCE/read-only.log"
cargo test --manifest-path "$fixture/source/ragon-rs/desk/Cargo.toml" -j "${CARGO_BUILD_JOBS:-4}" --lib -- "$name" --exact 2>&1 |
    tee "$log"
expect_cargo_pass "$log" "$name" || exit 1
finish_run
