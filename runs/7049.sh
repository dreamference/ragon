#!/usr/bin/env bash
# Tracker #7049: the Scheduled preview finds the next sparse minutely occurrence.
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=git,node,npm
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=7049
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD 2>/dev/null || true)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 7049 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source desktop/ui ragon-rs/vectors || exit 1
cd "$fixture/source/desktop/ui" || exit 1
install_js > "$RUN_EVIDENCE/npm-ui.log" 2>&1 || exit 1
npm test -- src/rrule.test.ts -t '#7049' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/tests-ui.json" > "$RUN_EVIDENCE/tests-ui.log" 2>&1 || exit 1
expect_vitest_passes "$RUN_EVIDENCE/tests-ui.json" 1 '#7049' || exit 1
finish_run
