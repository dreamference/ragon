#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux scope=shared kit=none tools=npm,node
# The packaged app's --version names the release it was packaged as, as About does.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6639 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop/electron
cd "$fixture/source/desktop/electron"
ELECTRON_SKIP_BINARY_DOWNLOAD=1 npm ci --ignore-scripts --no-audit --no-fund > "$RUN_EVIDENCE/install.log" 2>&1 ||
    { tail -n 25 "$RUN_EVIDENCE/install.log"; exit 1; }
npm test -- src/version.test.ts --reporter=json --outputFile="$RUN_EVIDENCE/version.json" \
    2>&1 | tee "$RUN_EVIDENCE/version.log"
expect_vitest_passes "$RUN_EVIDENCE/version.json" 7
finish_run
