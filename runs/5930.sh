#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=platform-specific kit=none tools=pwsh
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5930 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux
pwsh -NoProfile -File "$RUN_REPO/tests/windows/install-node.tests.ps1" -SshConsentOnly | tee "$RUN_EVIDENCE/checks-5930.log"
grep -F "ok   the validated content contains the new block and is installed" "$RUN_EVIDENCE/checks-5930.log" > /dev/null || { echo "not reported: ok   the validated content contains the new block and is installed"; exit 1; }
grep -F "ok   undo removes only the owned SSH configuration and receipt" "$RUN_EVIDENCE/checks-5930.log" > /dev/null || { echo "not reported: ok   undo removes only the owned SSH configuration and receipt"; exit 1; }
if grep -F "a late SSH failure puts" "$RUN_EVIDENCE/checks-5930.log" > /dev/null; then echo "ran an unrelated check: a late SSH failure puts"; exit 1; fi
if grep -F "uninstall keeps the model weights" "$RUN_EVIDENCE/checks-5930.log" > /dev/null; then echo "ran an unrelated check: uninstall keeps the model weights"; exit 1; fi
if grep -F "failed publication keeps" "$RUN_EVIDENCE/checks-5930.log" > /dev/null; then echo "ran an unrelated check: failed publication keeps"; exit 1; fi
finish_run
