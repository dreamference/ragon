#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=npm
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-5892}" RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 5892 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ide desktop ragon-rs specs contracts dreamference || exit 1
cd "$fixture/source/ide/vscode" || exit 1
install_js > "$RUN_EVIDENCE/npm.log" 2>&1 || exit 1
npm test -- src/extension.test.ts -t '#5892' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/tests.json" > "$RUN_EVIDENCE/tests.log" 2>&1 || exit 1
expect_vitest_passes "$RUN_EVIDENCE/tests.json" 22 '#5892' || exit 1
cd "$fixture/source/desktop/ui" || exit 1
install_js > "$RUN_EVIDENCE/npm-window.log" 2>&1 || exit 1
npm test -- src/AppEditor.test.tsx -t '#5892' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/tests-window.json" > "$RUN_EVIDENCE/tests-window.log" 2>&1 || exit 1
expect_vitest_passes "$RUN_EVIDENCE/tests-window.json" 2 '#5892' || exit 1
finish_run
