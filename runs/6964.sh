#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo,python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6964 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
name=auth::tests::another_local_accounts_wait_uses_the_pin_of_its_unavailable_primary
log=$RUN_EVIDENCE/primary-wait.log
cd "$fixture/src/codex-rs"
cargo test --release -p ragon-launcher --lib -j "${RAGON_RUN_JOBS:-4}" "$name" -- --exact >"$log" 2>&1
expect_cargo_pass "$log" "$name"
finish_run
