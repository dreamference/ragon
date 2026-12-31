#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=git,node,npm
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd -P)
export RUN_REPO=${RUN_REPO:-$root}
export RUN_PLATFORM=${RUN_PLATFORM:-linux}
export RUN_ISSUE=${RUN_ISSUE:-6577}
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
start_run 6577 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web ragon-rs/tests/fixtures ragon-rs/vectors
cd "$fixture/source/desktop/ui"
install_js
npm test -- src/AppChatCommands.test.tsx -t '#6577' --reporter=json --outputFile="$RUN_EVIDENCE/regression.json"
expect_vitest_passes "$RUN_EVIDENCE/regression.json" 1 '#6577'
finish_run
