#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=platform-specific kit=none tools=cargo
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6125 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ragon-rs/delegate ragon-rs/safegit ragon-rs/airgapped
test_name=exec::tests::killing_parent_runner_terminates_contained_child_tree
cargo test --manifest-path "$fixture/source/ragon-rs/delegate/Cargo.toml" --lib -- \
    "$test_name" --exact 2>&1 | tee "$RUN_EVIDENCE/6125.log"
expect_cargo_pass "$RUN_EVIDENCE/6125.log" "$test_name"
finish_run
