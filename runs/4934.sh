#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark scope=platform-specific kit=none tools=pwsh
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4934 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

harness="$RUN_REPO/tests/windows/raised-step.tests.ps1"
pwsh -NoLogo -NoProfile -File "$harness" -Prompt -PayloadOnly | tee "$RUN_EVIDENCE/prompt-payload.log"
pwsh -NoLogo -NoProfile -File "$harness" -PayloadOnly | tee "$RUN_EVIDENCE/elevated-payload.log"
finish_run
