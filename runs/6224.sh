#!/bin/bash
# est_minutes=1 needs=none platform=linux,mac,spark scope=shared kit=none tools=node
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6224 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
node --test browser-extension/firefox/test/content.test.mjs
finish_run
