#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,mac scope=shared kit=none tools=npm
# covers: moving a task between worktrees and staging, unstaging, reverting or editing a hunk in the desktop app keep the bytes of a file that is not UTF-8.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4770 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source desktop
cd "$fixture/source/desktop/electron"
install_js 2>&1 | tee "$RUN_EVIDENCE/npm.log"
npm test -- src/git.test.ts src/worktree.test.ts -t '#4770' \
    --reporter=json --outputFile="$RUN_EVIDENCE/bytes.json"
expect_vitest_passes "$RUN_EVIDENCE/bytes.json" 4 '#4770' || exit 1
cd ../ui
install_js 2>&1 | tee -a "$RUN_EVIDENCE/npm.log"
npm test -- src/diff.test.ts src/prtext.test.ts -t '#4770' \
    --reporter=json --outputFile="$RUN_EVIDENCE/page.json"
expect_vitest_passes "$RUN_EVIDENCE/page.json" 4 '#4770' || exit 1
finish_run
