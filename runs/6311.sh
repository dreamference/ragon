#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,mac scope=shared kit=none
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=6311
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD 2>/dev/null || true)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 6311 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source desktop ragon-rs/web/policy.json ragon-rs/web/admin-rest.json
cd "$fixture/source/desktop/electron"
install_js
npm test -- src/main-router.test.ts -t '#6311' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/router.json"
expect_vitest_passes "$RUN_EVIDENCE/router.json" 9 '#6311'
npm test -- src/send-queue.test.ts src/main-quit.test.ts -t '#6311' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/queue.json"
expect_vitest_passes "$RUN_EVIDENCE/queue.json" 19 '#6311'
cd "$fixture/source/desktop/ui"
install_js
npm test -- src/appWorktreeHandoff.test.tsx -t '#6311' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/vitest.json"
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 27 '#6311'
npm test -- src/appSendOrder.test.tsx -t '#6311' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/order.json"
expect_vitest_passes "$RUN_EVIDENCE/order.json" 2 '#6311'
npm test -- src/appSendWindows.test.tsx src/drafts.test.ts -t '#6311' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/windows.json"
expect_vitest_passes "$RUN_EVIDENCE/windows.json" 9 '#6311'
npm test -- src/appWorktrees.test.tsx -t "side chat's message before it" --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/side.json"
expect_vitest_passes "$RUN_EVIDENCE/side.json" 2 "side chat's message before it"
late_send='a first message in (Local|Worktree).*a second send meanwhile starts no second chat'
npm test -- src/appWorktrees.test.tsx -t "$late_send" --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/late-send.json"
expect_vitest_passes "$RUN_EVIDENCE/late-send.json" 2 "$late_send"
finish_run
