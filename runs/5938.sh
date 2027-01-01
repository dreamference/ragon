#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=npm
# Use a private copy and exercise both Windows fallback entry points without a web server.
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_PLATFORM=${RUN_PLATFORM:-linux}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_ISSUE=${RUN_ISSUE:-5938}
source "$RUN_REPO/runs/common.bash"
evidence=
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    evidence=$(mktemp -d)
    export RUN_EVIDENCE=$evidence
fi
cleanup_run() {
    if [[ -n $evidence ]]; then rm -rf -- "$evidence"; fi
}
start_run 5938 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
(cd "$RUN_REPO" && tar --exclude=node_modules --exclude=target -cf - desktop ragon-rs/web) | tar -xf - -C "$fixture"
chmod -R u+rwX "$fixture/desktop" "$fixture/ragon-rs"
(
    cd "$fixture/desktop/electron"
    npm ci --ignore-scripts --no-audit --no-fund
    ./node_modules/.bin/vitest run src/automations.test.ts -t '#5938' --maxWorkers 2 --reporter=json --outputFile="$RUN_EVIDENCE/5938.json"
    expect_vitest_passes "$RUN_EVIDENCE/5938.json" 1 "#5938"
) >"$RUN_EVIDENCE/5938.log" 2>&1 || { tail -n 25 "$RUN_EVIDENCE/5938.log"; exit 1; }
finish_run
