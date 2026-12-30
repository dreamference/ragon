#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5784 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop/ui desktop/shared ragon-rs/web
(
    cd "$fixture/source/desktop/ui"
    npm ci --prefer-offline --ignore-scripts --no-audit --no-fund
    npx --no-install vitest run src/admin/ask/ReferenceSearch.test.tsx -t '#5784' \
        --reporter=json --outputFile="$RUN_EVIDENCE/reference.json"
    expect_vitest_passes "$RUN_EVIDENCE/reference.json" 1 '#5784'
) > "$RUN_EVIDENCE/reference.log" 2>&1 || { tail -n 25 "$RUN_EVIDENCE/reference.log"; exit 1; }
finish_run
