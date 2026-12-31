#!/usr/bin/env bash
# Tracker #6725: a sync agent stopped while its `ragon archive` command runs tries the deletion again, and keeps a
# conversation that changed meanwhile. A hub on loopback and a stand-in `ragon`; no model or GPU.
# est_minutes=10 needs=none platform=linux scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6725 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
# The parent launcher manifest inherits its settings from the exported workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
for name in an_archive_that_never_ran_is_retried a_family_archived_only_in_part_is_finished \
    a_turn_after_an_interrupted_archive_keeps_the_conversation; do
    cargo test --manifest-path "$fixture/source/ragon-rs/sync/Cargo.toml" --test sync \
        "$name" -- --exact --nocapture 2>&1 | tee "$RUN_EVIDENCE/$name.log"
    expect_cargo_pass "$RUN_EVIDENCE/$name.log" "$name"
done
finish_run
