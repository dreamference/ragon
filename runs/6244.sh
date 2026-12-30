#!/bin/bash
# est_minutes=6 needs=none platform=windows scope=platform-specific kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6244 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
rm "$fixture/source/ragon-rs/Cargo.toml"
name=copy::tests::npm_workspace_junction_points_into_the_copy
log="$RUN_EVIDENCE/npm-junction.log"
cargo test --manifest-path "$fixture/source/ragon-rs/delegate/Cargo.toml" --lib \
    "$name" -- --exact > "$log" 2>&1
expect_cargo_pass "$log" "$name"
finish_run
