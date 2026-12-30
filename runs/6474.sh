#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6474 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [[ -n ${RUN_EXPORT:-} ]]; then
    workspace=$RUN_EXPORT/codex-rs
else
    export_codex
    workspace=$fixture/src/codex-rs
fi
cmp "$RUN_REPO/ragon-rs/src/update.rs" "$workspace/ragon/src/update.rs"
cd "$workspace"
name=update::tests::mac_client_update_reconciles_a_replaced_web_agent
cargo test --release -j "${CARGO_BUILD_JOBS:-6}" -p ragon-launcher --lib "$name" -- --exact 2>&1 |
    tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name"
finish_run
