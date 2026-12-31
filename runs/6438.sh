#!/usr/bin/env bash
# est_minutes=3 needs=none platform=mac scope=platform-specific kit=none tools=git,node,npm,xattr
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-6438}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 6438 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(git -C "$RUN_REPO" rev-parse HEAD) == "$RUN_HEAD" ]]
copy_source desktop ragon-rs/web/policy.json ragon-rs/web/admin-rest.json
cd "$fixture/source/desktop/electron"
install_js
npm test -- src/file-edit.test.ts -t '#6438' --reporter=json --outputFile="$RUN_EVIDENCE/handoff.json"
expect_vitest_passes "$RUN_EVIDENCE/handoff.json" 1 '#6438'
npm test -- src/main-router.test.ts -t 'routes file/save-edit' --reporter=json --outputFile="$RUN_EVIDENCE/router-6438.json"
expect_vitest_passes "$RUN_EVIDENCE/router-6438.json" 1 'routes file/save-edit'
finish_run
