#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux scope=shared kit=none tools=cargo
# Run script for tracker #6458: a damaged client node.json is moved aside and written anew; a logged-out VPN still proves nothing.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6458 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
for test in damaged_node_record_is_quarantined_and_repaired a_damaged_record_is_quarantined_by_the_first_read \
    a_live_network_replaces_a_malformed_saved_one; do
    name=destination::tests::$test
    (cd "$fixture/src/codex-rs" && cargo test --release -p ragon-launcher --lib -- --exact "$name") 2>&1 |
        tee "$RUN_EVIDENCE/$test.log"
    expect_cargo_pass "$RUN_EVIDENCE/$test.log" "$name"
done
finish_run
