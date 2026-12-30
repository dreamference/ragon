#!/usr/bin/env bash
# est_minutes=3 needs=none
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-6265}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 6265 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(git -C "$RUN_REPO" rev-parse HEAD) == "$RUN_HEAD" ]]
copy_source desktop
cd "$fixture/source/desktop/electron"
install_js
npm test -- src/worktree.test.ts -t 'Hand off with unfinished Git work' --reporter=json --outputFile="$RUN_EVIDENCE/handoff.json"
expect_vitest_passes "$RUN_EVIDENCE/handoff.json" 6 'Hand off with unfinished Git work'
finish_run
