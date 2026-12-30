#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=platform-specific kit=none tools=pwsh
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5627 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source install.ps1 tests/windows/install-node.tests.ps1
cd "$fixture/source"
shell=$(command -v pwsh || command -v powershell)
POWERSHELL_TELEMETRY_OPTOUT=1 "$shell" -NoProfile -File tests/windows/install-node.tests.ps1 -Regression 5627
finish_run
