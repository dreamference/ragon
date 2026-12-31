#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=git,node,npm
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-6318}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 6318 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(git -C "$RUN_REPO" rev-parse HEAD) == "$RUN_HEAD" ]]
copy_source desktop ragon-rs/web
# The App harness imports the Electron bridge fixture and its TOML reader.
cd "$fixture/source/desktop/electron"
install_js
cd "$fixture/source/desktop/ui"
install_js
npm test -- src/appWorktreeCleanup.test.tsx --reporter=json --outputFile="$RUN_EVIDENCE/cleanup.json"
expect_vitest_passes "$RUN_EVIDENCE/cleanup.json" 10
cd "$fixture/source/desktop/electron"
npm test -- src/main-router.test.ts -t '#6318' --reporter=json --outputFile="$RUN_EVIDENCE/cleanup-ipc.json"
expect_vitest_passes "$RUN_EVIDENCE/cleanup-ipc.json" 1 '#6318'
finish_run
