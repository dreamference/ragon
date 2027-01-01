#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=npm,node
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd -P)
export RUN_REPO=${RUN_REPO:-$root}
export RUN_PLATFORM=${RUN_PLATFORM:-linux}
export RUN_ISSUE=${RUN_ISSUE:-5804}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
owned_evidence=
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    owned_evidence=$(mktemp -d)
    export RUN_EVIDENCE=$owned_evidence
fi
cleanup_run() {
    if [[ -n $owned_evidence ]]; then rm -rf -- "$owned_evidence"; fi
}
source "$RUN_REPO/runs/common.bash"
start_run "5804" 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO/desktop/ui"
[[ -x node_modules/.bin/vitest ]] || npm ci --ignore-scripts --no-audit --no-fund
npm test -- src/AppShortcuts.test.tsx src/contrast.test.ts src/theme.test.ts src/styles.test.ts
finish_run
