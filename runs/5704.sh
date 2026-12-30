#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=git,node,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5704 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop/electron desktop/shared ragon-rs/vectors/desktop
cd "$fixture/source/desktop/electron"
install_js > "$RUN_EVIDENCE/npm.log" 2>&1
npm test -- src/board.test.ts -t 'compares the schema copy with LF or CRLF in either file' \
    --reporter=json --outputFile="$RUN_EVIDENCE/board.json"
expect_vitest_passes "$RUN_EVIDENCE/board.json" 1 'compares the schema copy with LF or CRLF in either file'
finish_run
