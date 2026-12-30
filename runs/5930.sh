#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=platform-specific kit=none tools=pwsh
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5930 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux
pwsh -NoProfile -File "$RUN_REPO/tests/windows/install-node.tests.ps1" -SshConsentOnly
finish_run
