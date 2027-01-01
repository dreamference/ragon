#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6821 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
# The parent launcher manifest inherits its settings from the exported workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
for name in an_excluded_folder_behind_a_link_is_the_folder_it_leads_to a_canonical_windows_folder_counts_in_both_spellings; do
    cargo test --manifest-path "$fixture/source/ragon-rs/sync/Cargo.toml" --lib \
        "config::tests::$name" -- --exact --nocapture 2>&1 | tee "$RUN_EVIDENCE/$name.log"
    expect_cargo_pass "$RUN_EVIDENCE/$name.log" "config::tests::$name"
done
finish_run
