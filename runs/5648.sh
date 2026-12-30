#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=platform kit=none tools=bash,git,node,npm
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-5648}" RUN_PLATFORM="${RUN_PLATFORM:-linux}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 5648 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web ragon-rs/tests/fixtures ragon-rs/vectors
cd "$fixture/source/desktop/electron"
install_js
npm test -- src/start.test.ts -t '#5648' --reporter=json --outputFile="$RUN_EVIDENCE/vitest.json"
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 1 '#5648'
finish_run
