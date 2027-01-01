#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux,spark scope=platform-specific kit=none tools=git,cargo,python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6959 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
name=update::tests::an_update_tells_why_the_nodes_own_part_failed
log=$RUN_EVIDENCE/node-upgrade.log
cd "$fixture/src/codex-rs"
cargo test --release -p ragon-launcher --lib -j "${RAGON_RUN_JOBS:-4}" "$name" -- --exact >"$log" 2>&1
expect_cargo_pass "$log" "$name"
finish_run
