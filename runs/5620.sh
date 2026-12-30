#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=platform-specific kit=none tools=pwsh,cargo,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5620 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source install.ps1 tests/windows/install-node.tests.ps1
cd "$fixture/source"
shell=$(command -v pwsh || command -v powershell)
POWERSHELL_TELEMETRY_OPTOUT=1 "$shell" -NoProfile -File tests/windows/install-node.tests.ps1 -Regression 5620
export_codex
cd "$fixture/src/codex-rs"
export CARGO_INCREMENTAL=0 CARGO_PROFILE_CI_TEST_DEBUG=false
name=update::tests::replace_aside_restores_old_binary_on_publish_failure
cargo test --profile ci-test -p ragon-launcher --lib -j "${CARGO_BUILD_JOBS:-4}" "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/replace-aside.log"
expect_cargo_pass "$RUN_EVIDENCE/replace-aside.log" "$name"
finish_run
