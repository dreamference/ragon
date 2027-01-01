#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux scope=shared kit=none tools=git,node,npm
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd -P)
export RUN_REPO=${RUN_REPO:-$root}
export RUN_PLATFORM=${RUN_PLATFORM:-linux}
export RUN_ISSUE=${RUN_ISSUE:-5217}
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
start_run 5217 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web ragon-rs/vectors
cd "$fixture/source/desktop/ui"
install_js > "$RUN_EVIDENCE/npm-ui.log" 2>&1
cd ../electron
install_js > "$RUN_EVIDENCE/npm-electron.log" 2>&1
if [[ -z ${CHROMIUM_EXECUTABLE:-} ]]; then
    npx --no-install playwright install chromium > "$RUN_EVIDENCE/chromium.log" 2>&1
fi
npx --no-install playwright test -c e2e/web-work.config.ts --grep '#5217' \
    2>&1 | tee "$RUN_EVIDENCE/browser.log"
expect_playwright_passes "$RUN_EVIDENCE/browser.log" 1
finish_run
