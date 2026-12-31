#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux scope=shared kit=none tools=node,npm
# covers: A failed attachment write in the desktop app leaves no partial file.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-6572}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 6572 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web
cd "$fixture/source/desktop/electron"
install_js
npm test -- src/ask.test.ts -t '#6572' --reporter=json --outputFile="$RUN_EVIDENCE/6572.json"
expect_vitest_passes "$RUN_EVIDENCE/6572.json" 1 '#6572'
finish_run
