#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac scope=shared kit=none tools=git,node,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5942 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

# What git.ts and its test import: the shared texts and the page's diff.
copy_source desktop/electron desktop/shared desktop/ui ragon-rs/web
cd "$fixture/source/desktop/electron"
install_js
npm test -- src/git.test.ts -t '#5942' --reporter=json --outputFile="$RUN_EVIDENCE/vitest.json"
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 19 '#5942'
finish_run
