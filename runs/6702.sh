#!/usr/bin/env bash
# Tracker #6702: a second Enter while a cloud task is being started submits no second task.
# The real desktop components in a test window; the app-server and the main process's cloud and index are stand-ins.
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=git,node,npm
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=6702
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD 2>/dev/null || true)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 6702 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source desktop ragon-rs/web ragon-rs/vectors || exit 1
cd "$fixture/source/desktop/ui" || exit 1
install_js > "$RUN_EVIDENCE/npm-ui.log" 2>&1 || exit 1
npm test -- src/appWorktrees.test.tsx -t '#6702|does not hold the next send back' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/tests-ui.json" > "$RUN_EVIDENCE/tests-ui.log" 2>&1 || exit 1
expect_vitest_passes "$RUN_EVIDENCE/tests-ui.json" 2 '#6702|does not hold the next send back' || exit 1
finish_run
