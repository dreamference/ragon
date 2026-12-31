#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6677 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
# The parent launcher manifest inherits its settings from the exported workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
for name in one_empty_rollout_holds_back_only_what_may_belong_to_a_deleted_family a_deletion_that_waits_for_an_empty_rollout_does_not_hold_other_threads_decisions; do
    cargo test --manifest-path "$fixture/source/ragon-rs/sync/Cargo.toml" --test sync \
        "$name" -- --exact --nocapture 2>&1 | tee "$RUN_EVIDENCE/$name.log"
    expect_cargo_pass "$RUN_EVIDENCE/$name.log" "$name"
done
finish_run
