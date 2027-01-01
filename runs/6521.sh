#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=platform-specific kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6521 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
# Build the sync crate outside the exported launcher workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
name=cli::tests::the_unit_treats_an_unpaired_exit_as_success
log="$RUN_EVIDENCE/sync-unit.log"
cargo test --manifest-path "$fixture/source/ragon-rs/sync/Cargo.toml" --lib -- "$name" --exact 2>&1 | tee "$log"
expect_cargo_pass "$log" "$name"
finish_run
