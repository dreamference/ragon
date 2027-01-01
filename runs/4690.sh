#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux,spark scope=platform-specific kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4690 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
# Build the web crate independently of the launcher workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
name=an_own_interface_tab_stays_open_after_node_add
cargo test --manifest-path "$fixture/source/ragon-rs/web/Cargo.toml" --test primary_only \
    "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/cargo.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" "$name"
finish_run
