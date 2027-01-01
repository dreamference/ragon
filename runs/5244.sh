#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5244 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [[ -z ${RUN_EXPORT:-} ]]; then
    export_codex
    RUN_EXPORT=$fixture/src
fi
cd "$RUN_EXPORT/codex-rs"
cmp "$RUN_REPO/ragon-rs/src/node_advertise_windows.rs" ragon/src/node_advertise_windows.rs
name=node_advertise_windows::tests::concurrent_forge_browse_fixtures_advertise_distinct_identities
cargo test --release -j "${CARGO_BUILD_JOBS:-6}" -p ragon-launcher --lib "$name" -- --exact 2>&1 |
    tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name"
finish_run
