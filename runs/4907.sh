#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4907 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(uname -s) == Linux ]]
copy_source ragon-rs
# The parent launcher manifest inherits its settings from the exported workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
unset RAGON_TEST_BACKLOG_FORMAT
cargo test --manifest-path "$fixture/source/ragon-rs/sync/Cargo.toml" --test sync \
    large_rollout_within_service_budget -- --exact --nocapture 2>&1 | tee "$RUN_EVIDENCE/backlog.log"
expect_cargo_pass "$RUN_EVIDENCE/backlog.log" large_rollout_within_service_budget
finish_run
