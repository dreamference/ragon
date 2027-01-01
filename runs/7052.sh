#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=git,node,npm
# Exercise both interrupted-removal cases with a Git script excluded from bare-name lookup.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7052 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop/electron desktop/shared desktop/ui ragon-rs/web
cd "$fixture/source/desktop/electron"
install_js
selection='#7052'
npm test -- src/worktree.test.ts -t "$selection" --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/7052.json"
expect_vitest_passes "$RUN_EVIDENCE/7052.json" 2 "$selection"
finish_run
