#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none tools=cargo,python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7055 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-docs-rs ragon-code-rs/src/index/quiet_hours.rs ragon-rs/airgapped ragon-rs/safegit
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$fixture/target}
name=a_collection_removed_during_a_run_is_not_indexed_again
cargo test --manifest-path "$fixture/source/ragon-docs-rs/Cargo.toml" --locked --test index \
    -j "${CARGO_BUILD_JOBS:-4}" "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/7055.log"
expect_cargo_pass "$RUN_EVIDENCE/7055.log" "$name"
finish_run
