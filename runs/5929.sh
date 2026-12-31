#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=platform-specific kit=none tools=pwsh
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5929 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux
pwsh -NoProfile -File "$RUN_REPO/tests/windows/install-node.tests.ps1" -LateSshOnly | tee "$RUN_EVIDENCE/checks-5929.log"
grep -F "ok   a late SSH failure puts the replaced models back" "$RUN_EVIDENCE/checks-5929.log" > /dev/null || { echo "not reported: ok   a late SSH failure puts the replaced models back"; exit 1; }
if grep -F "the validated content contains" "$RUN_EVIDENCE/checks-5929.log" > /dev/null; then echo "ran an unrelated check: the validated content contains"; exit 1; fi
if grep -F "uninstall keeps the model weights" "$RUN_EVIDENCE/checks-5929.log" > /dev/null; then echo "ran an unrelated check: uninstall keeps the model weights"; exit 1; fi
if grep -F "failed publication keeps" "$RUN_EVIDENCE/checks-5929.log" > /dev/null; then echo "ran an unrelated check: failed publication keeps"; exit 1; fi
finish_run
