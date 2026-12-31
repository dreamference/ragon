#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=platform-specific kit=none tools=pwsh
# covers: a node installed again over data with an unsettled model journal, and the notice of a changed PATH (#4764).
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5004 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source install.ps1 tests/windows/install-node.tests.ps1
cd "$fixture/source"
for number in 5004 4764; do
    POWERSHELL_TELEMETRY_OPTOUT=1 pwsh -NoLogo -NoProfile -File tests/windows/install-node.tests.ps1 -Regression "$number"
done
finish_run
