#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,node,npm,openssl
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
start_run 5122 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web contracts website/src/languages.json
cd "$fixture/source/desktop/electron"
install_js >"$RUN_EVIDENCE/npm.log" 2>&1
selection="signs in at the primary without slow RSA fixture keys|withholds the password from a stranger at a primary's door"
npm test -- src/admin-forward.test.ts -t "$selection" --maxWorkers 1 \
    --reporter=json --outputFile="$RUN_EVIDENCE/admin.json" >"$RUN_EVIDENCE/admin.log" 2>&1
expect_vitest_passes "$RUN_EVIDENCE/admin.json" 2 "$selection"
finish_run
