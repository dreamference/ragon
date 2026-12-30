#!/usr/bin/env bash
# est_minutes=4 needs=none tools=npm
set -euo pipefail
source "$(dirname "$0")/common.bash"
start_run 6147 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO/desktop/ui"
if [[ ! -x node_modules/.bin/vitest ]]; then
    npm ci --no-audit --no-fund
fi
node_modules/.bin/vitest run src/admin/pages/nodes/table/nodesTable.test.tsx -t 'opens the queued'
finish_run
