#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5646 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
test_name=sync_live::tests::start_routes_to_the_host_offering_its_project
cargo test --manifest-path "$RUN_REPO/ragon-rs/web/Cargo.toml" --lib "$test_name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$test_name"
finish_run
