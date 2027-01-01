#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,spark,mac scope=platform-specific kit=none tools=git,tar,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6971 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
git -C "$RUN_REPO" archive "$RUN_HEAD" ragon-rs/{delegate,safegit,airgapped} | tar -xf - -C "$fixture"
name=task::tests::venv_tool_finds_the_windows_environment
log=$RUN_EVIDENCE/windows-venv.log
cd "$fixture/ragon-rs/delegate"
cargo test --lib -j "${RAGON_RUN_JOBS:-4}" "$name" -- --exact >"$log" 2>&1
expect_cargo_pass "$log" "$name"
finish_run
