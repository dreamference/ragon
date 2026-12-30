#!/usr/bin/env bash
# est_minutes=3 needs=none
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-5671}" RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 5671 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs contracts
cd "$fixture/source/desktop/ui"
install_js
name='receives a follow-up when another browser already loaded the idle Ask question|joins an Ask question read from history when another browser starts a turn'
npm test -- src/AppSend.test.tsx -t "$name" --reporter=json --outputFile="$RUN_EVIDENCE/two-windows.json"
expect_vitest_passes "$RUN_EVIDENCE/two-windows.json" 2 "$name"
finish_run
