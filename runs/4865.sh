#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=platform-specific kit=none tools=pwsh
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4865 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

harness="$RUN_REPO/tests/windows/install-node.tests.ps1"
pwsh -NoLogo -NoProfile -File "$harness" -ProcessesOnly | tee "$RUN_EVIDENCE/node-process-checks.log"
grep -Eq '^All [1-9][0-9]* node process checks passed\.$' "$RUN_EVIDENCE/node-process-checks.log"
pwsh -NoLogo -NoProfile -File "$harness" -ProcessesOnly -UnavailableProcessLink |
    tee "$RUN_EVIDENCE/node-process-unavailable-link.log"
grep -Fxq 'SKIP node process checks: the fixture link cannot expose ragon.exe' "$RUN_EVIDENCE/node-process-unavailable-link.log"
finish_run
