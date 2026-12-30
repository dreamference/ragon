#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6162 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs/apps ragon-rs/airgapped ragon-rs/node-locator || exit 1
cd "$fixture/source/ragon-rs/apps" || exit 1
export CARGO_INCREMENTAL=0
name=mcp::tests::a_long_name_cut_never_ends_in_a_space_or_a_dot
cargo test --lib -- --exact "$name" 2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name" || exit 1
finish_run
