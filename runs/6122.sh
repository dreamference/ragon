#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac,spark scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6122 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
mkdir -p "$fixture/ragon-rs"
for crate in delegate safegit airgapped; do
    cp -R "$RUN_REPO/ragon-rs/$crate" "$fixture/ragon-rs/"
done
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
test_name=watch::tests::timeout_watch_respects_long_targets_and_explicit_deadlines
cargo test --manifest-path "$fixture/ragon-rs/delegate/Cargo.toml" --lib --jobs "${CARGO_BUILD_JOBS:-2}" "$test_name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/test.log"
expect_cargo_pass "$RUN_EVIDENCE/test.log" "$test_name"
finish_run
