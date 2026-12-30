#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 2150 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs/apps ragon-rs/airgapped ragon-rs/node-locator
cd "$fixture/source/ragon-rs/apps"
test_name=mcp::tests::a_send_with_a_stale_desk_switch_explains_how_to_restage_it
cargo test -j "${CARGO_BUILD_JOBS:-4}" --lib "$test_name" -- --exact | tee "$RUN_EVIDENCE/desk-work.log"
expect_cargo_pass "$RUN_EVIDENCE/desk-work.log" "$test_name"
finish_run
