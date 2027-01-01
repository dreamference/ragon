#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6949 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
# Build the sync crate outside the launcher workspace.
rm -f "$fixture/source/ragon-rs/Cargo.toml"
name=a_second_agent_on_one_home_ends
cargo test --manifest-path "$fixture/source/ragon-rs/sync/Cargo.toml" --test cli \
    "$name" -- --exact --nocapture 2>&1 | tee "$RUN_EVIDENCE/$name.log"
expect_cargo_pass "$RUN_EVIDENCE/$name.log" "$name"
finish_run
