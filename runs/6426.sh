#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=npm,git
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE=6426 RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]' | sed 's/^darwin$/mac/')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-proof-6426-$RUN_HEAD}"
source "$RUN_REPO/runs/common.bash"
start_run 6426 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web
(
    cd "$fixture/source/desktop/ui"
    npm ci --ignore-scripts --no-audit --no-fund
    node_modules/.bin/vitest run src/appWorktrees.test.tsx -t '#6426' \
        --reporter=json --outputFile="$RUN_EVIDENCE/test.json"
    expect_vitest_passes "$RUN_EVIDENCE/test.json" 1 '#6426'
) > "$RUN_EVIDENCE/test.log" 2>&1 || { tail -n 25 "$RUN_EVIDENCE/test.log"; exit 1; }
finish_run
