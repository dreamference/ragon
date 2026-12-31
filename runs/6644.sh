#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,mac scope=platform-specific kit=none tools=node,npm
# covers: the real bootstrap with Windows stood in for: a copy the Start menu entry does not start leaves the
# ragon:// handler alone, the installed copy (also a version started in its place) takes it, Linux registers as before. No Windows registry is read.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6644 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source desktop ragon-rs/web
cd "$fixture/source/desktop/electron"
install_js 2>&1 | tee "$RUN_EVIDENCE/npm.log"
selection='the ragon:// handler on Windows'
npm test -- src/bootstrap.test.ts -t "$selection" --reporter=json --outputFile="$RUN_EVIDENCE/handler.json"
expect_vitest_passes "$RUN_EVIDENCE/handler.json" 5 "$selection" || exit 1
finish_run
