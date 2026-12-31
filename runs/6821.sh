#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6821 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
# The parent launcher manifest inherits its settings from the exported workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
name=config::tests::an_excluded_folder_behind_a_link_is_the_folder_it_leads_to
cargo test --manifest-path "$fixture/source/ragon-rs/sync/Cargo.toml" --lib \
    "$name" -- --exact --nocapture 2>&1 | tee "$RUN_EVIDENCE/test.log"
expect_cargo_pass "$RUN_EVIDENCE/test.log" "$name"
finish_run
