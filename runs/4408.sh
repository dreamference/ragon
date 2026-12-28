#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux scope=shared kit=none
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}"
export RUN_ISSUE="${RUN_ISSUE:-4408}"
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    RUN_EVIDENCE=$(mktemp -d)
    cleanup_run() { rm -rf -- "$RUN_EVIDENCE"; }
    export RUN_EVIDENCE
fi
source "$RUN_REPO/runs/common.bash"
start_run 4408 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web ragon-rs/tests/fixtures ragon-rs/vectors
pattern='#4408|#4407'
cd "$fixture/source/desktop/electron"
install_js
npm test -- src/main-router.test.ts -t "$pattern" --reporter=json --outputFile="$RUN_EVIDENCE/main.json"
expect_vitest_passes "$RUN_EVIDENCE/main.json" 7 "$pattern"
cd "$fixture/source/desktop/ui"
install_js
npm test -- src/appSignedOut.test.tsx -t "$pattern" --reporter=json --outputFile="$RUN_EVIDENCE/ui.json"
expect_vitest_passes "$RUN_EVIDENCE/ui.json" 6 "$pattern"
finish_run
